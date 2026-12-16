//! Material-aware bounce-light estimate for the title's no-ray-tracing path.
//! Adapted from LumeGX-RDNA1, dfe2d841adb0f85d9961e7781dc234a76c276653,
//! crates/larp-gpu/src/ambient.rs (GPL-3.0-or-later).
//!
//! The existing deferred lighting pass still runs. A small reduction estimates
//! the average light reaching visible surfaces. The fill adds a share of that
//! light multiplied by the surface color and ambient occlusion, before exposure
//! and FSR. Bright surfaces fade out of the fill.

pub(crate) mod exposure;
mod inputs;
mod material;
pub(crate) use material::scatter;
pub(crate) use inputs::{log_inputs, observe_table};

use std::cell::{Cell, RefCell};
use std::sync::{Arc, Once, OnceLock, Weak};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Result;

use crate::host::{Host, HostList, transition};
use crate::resource::HostTexture;

// These hashes and formats identify the buffers on the 1.0.2.1 title build.
const COMBINE: &str = "577248728544d74b"; // CS_ApplyCombinedDeferred
const GATHER: &str = "940c2635dc1312f4"; // CS_FinalGather
const BENT_CONES: &str = "117143a278e9a631"; // CS_ScreenSpaceBentConesCheckerboard

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    None,
    Combine,
    Gather,
    BentCones,
    Atmosphere(u8),
}

thread_local! {
    static ROLE: Cell<Role> = const { Cell::new(Role::None) };
    static SCENE: RefCell<(Option<Input>, bool)> = const { RefCell::new((None, false)) };
}

#[derive(Clone)]
struct Input {
    resource: usize,
    copy: Weak<HostTexture>,
    frame: u64,
}

static ALBEDO: inputs::Recent = inputs::Recent::new();
static OCCLUSION: inputs::Recent = inputs::Recent::new();

// The no-RT path can leave zero light on all visible materials. Bound
// the minimum in scene units by the maximum possible exposure. Only
// raise the minimum after verifying the matching exposure constants.
const GRID: [u32; 2] = [16, 9];
pub(crate) const MEAN_BYTES: u64 = (1 + GRID[0] * GRID[1]) as u64 * 16;
const PARAMETERS: u32 = 8;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Lighting {
    #[default]
    Previous,
    Natural,
    Interior,
    Daylight,
    Steady,
    Relight,
}

impl Lighting {
    fn select(name: Option<&str>, eligible: bool) -> Self {
        if !eligible {
            return Self::Previous;
        }
        match name.map(str::trim) {
            Some("steady") => Self::Steady,
            Some("relight") => Self::Relight,
            Some("daylight") => Self::Daylight,
            Some("natural") => Self::Natural,
            Some("interior") => Self::Interior,
            _ => Self::Previous,
        }
    }

    fn parameters(self, strength: f32, size: (u64, u32), bent: bool) -> [u32; PARAMETERS as usize] {
        let (minimum, grid) = match self {
            Self::Previous | Self::Relight => (0.0f32, [0, 0]),
            Self::Natural => (0.08 / 64.0, GRID),
            Self::Interior => (0.15 / 64.0, GRID),
            Self::Daylight => (exposure::minimum(), GRID),
            Self::Steady => (exposure::steady_minimum(), [0, 0]),
        };
        [strength.to_bits(), size.0 as u32, size.1, u32::from(bent),
            minimum.to_bits(), grid[0], grid[1], match self {
                Self::Steady => 2, Self::Daylight => 1, _ => 0,
            }]
    }
}

pub(crate) fn on_amd_without_dxr() -> bool {
    static ELIGIBLE: OnceLock<bool> = OnceLock::new();
    let Some(host) = crate::host::host() else { return false };
    *ELIGIBLE.get_or_init(|| {
        host.is_amd() && crate::host::raytracing_tier(&host.device)
            .is_some_and(|tier| tier < D3D12_RAYTRACING_TIER_1_1.0)
    })
}

fn lighting() -> Lighting {
    static MODE: OnceLock<Lighting> = OnceLock::new();
    if crate::host::host().is_none() {
        return Lighting::Previous;
    }
    *MODE.get_or_init(|| {
        let name = std::env::var("LARP_RDNA1_LIGHTING").ok();
        let profile = Lighting::select(name.as_deref(), on_amd_without_dxr());
        if profile == Lighting::Relight {
            tracing::info!("RDNA 1 Relight: capture at FinalGather, single-use material light, no colour grade");
        } else if profile == Lighting::Steady {
            tracing::info!("RDNA 1 steady lighting: tracked material, neutral fill, ungraded scene");
        } else if profile != Lighting::Previous {
            tracing::info!(?profile, "RDNA 1 lighting: local diffuse bounce and scene colour enabled");
        }
        profile
    })
}

fn track_bindings() -> bool {
    matches!(lighting(), Lighting::Steady | Lighting::Relight)
}

fn steady() -> bool {
    lighting() == Lighting::Steady
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Grade { Off, Natural, Daylight }

pub(crate) fn grade_scene() -> Grade {
    match lighting() {
        Lighting::Previous | Lighting::Steady | Lighting::Relight => Grade::Off,
        Lighting::Daylight => Grade::Daylight,
        Lighting::Natural | Lighting::Interior => Grade::Natural,
    }
}

fn fill() -> f32 {
    static FILL: OnceLock<f32> = OnceLock::new();
    *FILL.get_or_init(|| {
        let strength = std::env::var("LARP_AMBIENT_FILL")
            .ok()
            .and_then(|value| value.trim().parse::<f32>().ok())
            .filter(|value| (0.0..=0.25).contains(value))
            .unwrap_or(0.0);
        if strength > 0.0
            && crate::host::host().is_some_and(|host| {
                crate::host::raytracing_tier(&host.device).is_some_and(|tier| tier < D3D12_RAYTRACING_TIER_1_1.0)
            })
        {
            tracing::info!(strength, "ambient fill: waiting for deferred lighting inputs");
            strength
        } else {
            0.0
        }
    })
}

/// Texture uses are recorded by the existing binding path, including indirect
/// gathers. The guard resets the stage marker even if a binding fails.
pub(crate) struct Binding;

impl Role {
    pub(crate) fn of(hash: &str) -> Self {
        match hash {
            COMBINE => Role::Combine,
            GATHER => Role::Gather,
            BENT_CONES => Role::BentCones,
            _ => crate::pipeline::atmosphere_index(hash).map_or(Role::None, Role::Atmosphere),
        }
    }
}

impl Binding {
    pub(crate) fn stage(role: Role) -> Option<Self> {
        if role == Role::None || fill() <= 0.0 { return None; }
        if let Role::Atmosphere(index) = role {
            if track_bindings() || crate::pipeline::thin_haze() {
                crate::pipeline::note_atmosphere(index);
            }
            if !crate::pipeline::thin_haze() || !crate::pipeline::known_diffusion(index) {
                return None;
            }
            scatter::begin();
        }
        ROLE.set(role);
        if role == Role::Gather && lighting() == Lighting::Relight {
            material::begin();
        }
        if role == Role::Combine {
            SCENE.with_borrow_mut(|scene| *scene = (None, false));
        }
        Some(Self)
    }
}

impl Drop for Binding {
    fn drop(&mut self) {
        ROLE.set(Role::None);
    }
}

pub(crate) fn seen(resource: usize, copy: &Arc<HostTexture>, unordered: bool) {
    observe(resource, copy, unordered, None);
}

fn observe(resource: usize, copy: &Arc<HostTexture>, unordered: bool, replay: Option<(u8, usize)>) {
    let role = ROLE.get();
    if !matches!(
        (role, unordered),
        (Role::Combine | Role::Atmosphere(_), true) | (Role::Gather, false) | (Role::BentCones, true)
    ) {
        return;
    }
    // SAFETY: the caller holds a reference to the live texture.
    let desc = unsafe { copy.texture.GetDesc() };
    if desc.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
        || desc.MipLevels != 1 || desc.DepthOrArraySize != 1 || desc.SampleDesc.Count != 1
    {
        return;
    }
    if let Role::Atmosphere(_) = role {
        scatter::observe(copy, desc.Format);
        return;
    }
    if role == Role::Gather && lighting() == Lighting::Relight {
        material::observe(copy, desc.Format, replay);
        return;
    }
    let input = || Input { resource, copy: Arc::downgrade(copy), frame: crate::frame::current() };
    match (role, desc.Format) {
        (Role::Combine, DXGI_FORMAT_R16G16B16A16_FLOAT) => SCENE.with_borrow_mut(|(scene, ambiguous)| {
            if scene.as_ref().is_some_and(|seen| seen.resource != resource) {
                *ambiguous = true;
            } else {
                *scene = Some(input());
            }
        }),
        (Role::Gather, DXGI_FORMAT_R8G8B8A8_TYPELESS) => {
            if ALBEDO.remember(input(), steady()) && replay.is_some() { inputs::RECOVERED.add(); }
        }
        // FinalGather also reads the cone buffer (table 0, slot 100,
        // confirmed in vodka's 940c2635dc1312f4.compute.tsrvs). Accept
        // only that binding when the writer ran on another list.
        (Role::Gather, DXGI_FORMAT_R10G10B10A2_TYPELESS | DXGI_FORMAT_R10G10B10A2_UNORM)
            if replay == Some((0, 100)) && steady() => {
            OCCLUSION.remember(input(), true);
        }
        (Role::BentCones, DXGI_FORMAT_R10G10B10A2_TYPELESS | DXGI_FORMAT_R10G10B10A2_UNORM) => {
            OCCLUSION.remember(input(), steady());
        }
        _ => {}
    }
}

pub(crate) fn gathered(list: &HostList, state: &mut crate::draw::State) {
    if fill() > 0.0 && lighting() == Lighting::Relight {
        material::gather(list, state);
    }
}

pub(crate) fn dispatched(list: &HostList, state: &mut crate::draw::State, role: Role) {
    if role == Role::Gather {
        gathered(list, state);
        return;
    }
    if role != Role::Combine || fill() <= 0.0 {
        return;
    }
    let (scene, ambiguous) = SCENE.with_borrow_mut(|target| std::mem::take(target));
    if crate::pipeline::thin_haze() && !ambiguous && let Some(target) = &scene {
        scatter::remember(&target.copy, target.frame);
    }
    if lighting() == Lighting::Relight {
        material::combine(list, state, scene.filter(|_| !ambiguous).and_then(|s| s.copy.upgrade()));
        return;
    }
    let track = steady();
    if track { inputs::COMBINES.add(); }
    let Some(scene) = scene.filter(|_| !ambiguous).and_then(|s| s.copy.upgrade()) else {
        if track { inputs::NO_TARGET.add(); }
        return;
    };
    // SAFETY: the upgraded reference keeps the texture live.
    let desc = unsafe { scene.texture.GetDesc() };
    let size = (desc.Width, desc.Height);
    let frame = crate::frame::current();
    let (albedo_resource, albedo) = match ALBEDO.readable(list, frame, size, track) {
        Ok(pair) => pair,
        Err(why) => {
            if track { why.add(); }
            static WARNED: Once = Once::new();
            WARNED.call_once(|| tracing::info!("ambient fill: waiting for matching readable G-buffer color"));
            return;
        }
    };
    let bent = OCCLUSION.readable(list, frame, size, track).ok();
    if track && bent.is_none() { inputs::NO_CONE.add(); }
    let Some(host) = crate::host::host() else { return };
    let Some(pass) = Pass::get(&host.device) else { return };
    let Some(mean) = list.ambient_mean(host) else { return };

    const READ: u32 = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE.0 as u32;
    list.uses(albedo_resource as crate::object::This, &albedo, READ);
    if let Some((resource, texture)) = &bent {
        list.uses(*resource as crate::object::This, texture, READ);
    }
    if record(host, list, pass, &scene.texture, &albedo.texture, bent.as_ref().map(|(_, t)| &t.texture), &mean, size) {
        if track { inputs::RECORDED.add(); }
        crate::comparison::note(crate::comparison::LIGHT, 1);
        state.after_foreign(list);
        static REPORTED: Once = Once::new();
        REPORTED.call_once(|| tracing::info!(width = size.0, height = size.1, ao = bent.is_some(), "ambient fill: applied behind deferred lighting"));
    }
}

fn record(
    host: &Host,
    list: &HostList,
    pass: &Pass,
    scene: &ID3D12Resource,
    albedo: &ID3D12Resource,
    bent: Option<&ID3D12Resource>,
    mean: &ID3D12Resource,
    size: (u64, u32),
) -> bool {
    let mut descriptors = list.clear_uav_descriptors.lock().unwrap_or_else(|e| e.into_inner());
    let Ok((page, start)) = descriptors.allocate_span(&host.device, 3) else { return false };
    let cpu = page.cpu_start + (start * page.step) as usize;
    let gpu = D3D12_GPU_DESCRIPTOR_HANDLE { ptr: page.gpu_start + u64::from(start * page.step) };
    let constants = lighting().parameters(fill(), size, bent.is_some());
    crate::cardzones::own(list, "layer: ambient fill");
    // SAFETY: the host list owns the page, inputs and mean buffer through the fence.
    unsafe {
        record_pass(&host.device, &list.list, &page.heap, cpu, gpu, page.step,
            pass, scene, albedo, bent, mean, constants, |before, after| order(list, before, after));
    }
    true
}

// The runtime and the standalone pixel checks bind the same descriptors,
// root parameters and dispatch sizes. The latter can also run on devices
// without enhanced barriers.
#[allow(clippy::too_many_arguments)]
unsafe fn record_pass(
    device: &ID3D12Device,
    l: &ID3D12GraphicsCommandList,
    heap: &ID3D12DescriptorHeap,
    cpu_start: usize,
    gpu: D3D12_GPU_DESCRIPTOR_HANDLE,
    step: u32,
    pass: &Pass,
    scene: &ID3D12Resource,
    albedo: &ID3D12Resource,
    bent: Option<&ID3D12Resource>,
    mean: &ID3D12Resource,
    constants: [u32; PARAMETERS as usize],
    sync: impl Fn(D3D12_BARRIER_SYNC, D3D12_BARRIER_SYNC),
) {
    let cpu = |offset: u32| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu_start + (offset * step) as usize };
    let read = D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() },
        },
    };
    let bent_view = D3D12_SHADER_RESOURCE_VIEW_DESC { Format: DXGI_FORMAT_R10G10B10A2_UNORM, ..read };
    let write = D3D12_UNORDERED_ACCESS_VIEW_DESC {
        Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
        ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
        Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_UAV::default() },
    };
    // SAFETY: open list, live plane resources held by the list's texture uses,
    // per-list descriptors and mean buffer retained until GPU completion.
    unsafe {
        device.CreateShaderResourceView(albedo, Some(&read), cpu(0));
        if let Some(bent) = bent {
            device.CreateShaderResourceView(bent, Some(&bent_view), cpu(1));
        } else {
            device.CreateShaderResourceView(albedo, Some(&read), cpu(1));
        }
        device.CreateUnorderedAccessView(scene, None::<&ID3D12Resource>, Some(&write), cpu(2));
        l.ResourceBarrier(&[transition(mean, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)]);
        sync(D3D12_BARRIER_SYNC_ALL_SHADING, D3D12_BARRIER_SYNC_COMPUTE_SHADING);
        l.SetDescriptorHeaps(&[Some(heap.clone())]);
        l.SetComputeRootSignature(&pass.root);
        l.SetComputeRoot32BitConstants(0, constants.len() as u32, constants.as_ptr().cast(), 0);
        l.SetComputeRootDescriptorTable(1, gpu);
        l.SetComputeRootUnorderedAccessView(2, mean.GetGPUVirtualAddress());
        l.SetPipelineState(&pass.average);
        l.Dispatch(1 + constants[5] * constants[6], 1, 1);
        sync(D3D12_BARRIER_SYNC_COMPUTE_SHADING, D3D12_BARRIER_SYNC_COMPUTE_SHADING);
        l.SetPipelineState(&pass.fill);
        let span = if constants[7] == 1 { 16 } else { 8 };
        l.Dispatch(constants[1].div_ceil(span), constants[2].div_ceil(span), 1);
        sync(D3D12_BARRIER_SYNC_COMPUTE_SHADING, D3D12_BARRIER_SYNC_ALL_SHADING);
        l.ResourceBarrier(&[transition(mean, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON)]);
    }
}

fn order(list: &HostList, before: D3D12_BARRIER_SYNC, after: D3D12_BARRIER_SYNC) {
    let barrier = D3D12_GLOBAL_BARRIER {
        SyncBefore: before,
        SyncAfter: after,
        AccessBefore: D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
        AccessAfter: D3D12_BARRIER_ACCESS_UNORDERED_ACCESS | D3D12_BARRIER_ACCESS_SHADER_RESOURCE,
    };
    // SAFETY: open list and a live local barrier for this call.
    unsafe {
        list.list7.Barrier(&[D3D12_BARRIER_GROUP {
            Type: D3D12_BARRIER_TYPE_GLOBAL,
            NumBarriers: 1,
            Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: &barrier },
        }]);
    }
}

struct Pass {
    root: ID3D12RootSignature,
    fill: ID3D12PipelineState,
    average: ID3D12PipelineState,
}

impl Pass {
    fn get(device: &ID3D12Device) -> Option<&'static Self> {
        static PASS: OnceLock<Option<Pass>> = OnceLock::new();
        PASS.get_or_init(|| match Self::new(device) {
            Ok(pass) => Some(pass),
            Err(error) => {
                tracing::warn!(%error, "ambient fill: unable to create the lighting pass");
                None
            }
        }).as_ref()
    }

    fn new(device: &ID3D12Device) -> Result<Self> {
        Self::with_shaders(device, true)
    }

    fn with_shaders(device: &ID3D12Device, embedded: bool) -> Result<Self> {
        let mut support = D3D12_FEATURE_DATA_FORMAT_SUPPORT {
            Format: DXGI_FORMAT_R16G16B16A16_FLOAT, ..Default::default()
        };
        // SAFETY: valid feature output structure for this feature query.
        unsafe {
            device.CheckFeatureSupport(D3D12_FEATURE_FORMAT_SUPPORT, (&raw mut support).cast(),
                size_of_val(&support) as u32)?;
        }
        if !support.Support2.contains(D3D12_FORMAT_SUPPORT2_UAV_TYPED_LOAD | D3D12_FORMAT_SUPPORT2_UAV_TYPED_STORE) {
            return Err(windows::core::Error::new(windows::Win32::Foundation::E_NOTIMPL, "FP16 scene UAV load/store"));
        }
        let ranges = [
            D3D12_DESCRIPTOR_RANGE { RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV, NumDescriptors: 2, ..Default::default() },
            D3D12_DESCRIPTOR_RANGE {
                RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_UAV, NumDescriptors: 1,
                OffsetInDescriptorsFromTableStart: 2, ..Default::default()
            },
        ];
        let params = [
            crate::host::root_param_constants(0, PARAMETERS),
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE { NumDescriptorRanges: 2, pDescriptorRanges: ranges.as_ptr() },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_UAV,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    Descriptor: D3D12_ROOT_DESCRIPTOR { ShaderRegister: 1, RegisterSpace: 0 },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
        ];
        let desc = D3D12_ROOT_SIGNATURE_DESC {
            NumParameters: params.len() as u32, pParameters: params.as_ptr(), ..Default::default()
        };
        // SAFETY: the description and serialized root stay live through creation.
        let root: ID3D12RootSignature = unsafe {
            let mut blob = None;
            D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None)?;
            let blob = blob.ok_or_else(windows::core::Error::empty)?;
            device.CreateRootSignature(
                0, std::slice::from_raw_parts(blob.GetBufferPointer().cast(), blob.GetBufferSize()))?
        };
        let pipeline = |name, dxil: &[u8], source| {
            crate::host::internal_compute(device, &root, name, if embedded { dxil } else { &[] }, source)
        };
        let fill = pipeline("ambient fill", include_bytes!(concat!(env!("OUT_DIR"), "/ambient-fill.dxil")),
            include_str!("../shaders/ambient-fill.hlsl"))?;
        let average = pipeline("ambient average", include_bytes!(concat!(env!("OUT_DIR"), "/ambient-average.dxil")),
            include_str!("../shaders/ambient-average.hlsl"))?;
        Ok(Self { fill, average, root })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;

    #[test]
    fn classify_only_the_deferred_inputs_before_binding() {
        assert!(Role::of(COMBINE) == Role::Combine);
        assert!(Role::of(GATHER) == Role::Gather);
        assert!(Role::of(BENT_CONES) == Role::BentCones);
        assert!(Binding::stage(Role::of("unrelated")).is_none());
        assert!(ROLE.get() == Role::None);
    }

    #[test]
    fn local_lighting_is_explicit_and_only_for_amd_without_dxr() {
        assert_eq!(Lighting::select(Some("relight"), false), Lighting::Previous);
        assert_eq!(Lighting::select(Some("relight"), true), Lighting::Relight);
        assert_eq!(Lighting::select(Some("steady"), false), Lighting::Previous);
        assert_eq!(Lighting::select(Some("steady"), true), Lighting::Steady);
        assert_eq!(Lighting::select(Some("daylight"), false), Lighting::Previous);
        assert_eq!(Lighting::select(Some("daylight"), true), Lighting::Daylight);
        assert_eq!(Lighting::select(Some("natural"), true), Lighting::Natural);
        assert_eq!(Lighting::select(Some("interior"), true), Lighting::Interior);
        for (name, amd, no_dxr) in [
            (None, true, true), (Some("other"), true, true),
            (Some("natural"), false, true), (Some("interior"), true, false),
        ] {
            assert_eq!(Lighting::select(name, amd && no_dxr), Lighting::Previous);
        }
    }

    #[test]
    fn the_floor_is_bounded_and_each_light_cell_has_a_slot() {
        let pack = |mode: Lighting| mode.parameters(0.04, (1152, 648), true);
        let reference = pack(Lighting::Previous);
        assert_eq!(&reference[4..], &[0, 0, 0, 0]);
        let steady = pack(Lighting::Steady);
        assert_eq!(&steady[5..], &[0, 0, 2]);
        assert_eq!(f32::from_bits(steady[4]), 0.14 / 64.0);
        let day = pack(Lighting::Daylight);
        assert_eq!(&day[5..], &[GRID[0], GRID[1], 1]);
        assert_eq!(f32::from_bits(day[4]), 0.14 / 64.0);
        for mode in [Lighting::Natural, Lighting::Interior] {
            let args = pack(mode);
            assert_eq!(&args[..4], &reference[..4]);
            assert_eq!(u64::from(1 + args[5] * args[6]) * 16, MEAN_BYTES);
            assert!((0.075..=0.15).contains(&(f32::from_bits(args[4]) * 64.0)));
        }
        assert!(f32::from_bits(pack(Lighting::Natural)[4]) < f32::from_bits(pack(Lighting::Interior)[4]));
    }

    #[test]
    fn ambient_shaders_create_pipelines() {
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: default adapter and a valid output pointer.
        unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_11_0, &mut device) }.expect("a D3D12 device");
        match Pass::new(&device.expect("device output")) {
            Ok(_) => {}
            Err(error) if error.code() == windows::Win32::Foundation::E_NOTIMPL
                && error.message().contains("FP16 scene UAV load/store") =>
            {
                eprintln!("adapter does not support FP16 typed UAV load/store");
            }
            Err(error) => panic!("ambient pipeline creation failed: {error}"),
        }
    }
}

#[cfg(any(test, feature = "rdna1-check"))]
mod check;
#[cfg(any(test, feature = "rdna1-check"))]
pub(crate) use check::check;
