//! Material-aware bounce-light estimate for the title's no-ray-tracing path.
//! Adapted from LumeGX-RDNA1, dfe2d841adb0f85d9961e7781dc234a76c276653,
//! crates/larp-gpu/src/ambient.rs (GPL-3.0-or-later).
//!
//! The existing deferred lighting pass still runs. A small reduction estimates
//! the average light reaching visible surfaces. The fill adds a share of that
//! light multiplied by the surface color and ambient occlusion, before exposure
//! and FSR. Bright surfaces fade out of the fill.

use std::cell::{Cell, RefCell};
use std::sync::{Arc, Mutex, Once, OnceLock, Weak};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::{Result, s};

use crate::barriers::{ACCESS_SHADER_RESOURCE, holds};
use crate::host::{Host, HostList, transition};
use crate::resource::HostTexture;

// These hashes and formats identify the buffers on the 1.0.2.1 title build.
const COMBINE: &str = "577248728544d74b"; // CS_ApplyCombinedDeferred
const GATHER: &str = "940c2635dc1312f4"; // CS_FinalGather
const BENT_CONES: &str = "117143a278e9a631"; // CS_ScreenSpaceBentConesCheckerboard

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    None,
    Combine,
    Gather,
    BentCones,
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

static ALBEDO: Mutex<Option<Input>> = Mutex::new(None);
static OCCLUSION: Mutex<Option<Input>> = Mutex::new(None);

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

impl Binding {
    pub(crate) fn stage(hash: &str) -> Self {
        let role = match hash {
            COMBINE if fill() > 0.0 => Role::Combine,
            GATHER if fill() > 0.0 => Role::Gather,
            BENT_CONES if fill() > 0.0 => Role::BentCones,
            _ => Role::None,
        };
        ROLE.set(role);
        if role == Role::Combine {
            SCENE.with_borrow_mut(|scene| *scene = (None, false));
        }
        Self
    }
}

impl Drop for Binding {
    fn drop(&mut self) {
        ROLE.set(Role::None);
    }
}

pub(crate) fn seen(resource: usize, copy: &Arc<HostTexture>, unordered: bool) {
    let role = ROLE.get();
    if !matches!(
        (role, unordered),
        (Role::Combine, true) | (Role::Gather, false) | (Role::BentCones, true)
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
            *ALBEDO.lock().unwrap_or_else(|e| e.into_inner()) = Some(input());
        }
        (Role::BentCones, DXGI_FORMAT_R10G10B10A2_TYPELESS | DXGI_FORMAT_R10G10B10A2_UNORM) => {
            *OCCLUSION.lock().unwrap_or_else(|e| e.into_inner()) = Some(input());
        }
        _ => {}
    }
}

fn readable(
    input: &Mutex<Option<Input>>,
    list: &HostList,
    frame: u64,
    size: (u64, u32),
) -> Option<(usize, Arc<HostTexture>)> {
    let input = input.lock().unwrap_or_else(|e| e.into_inner()).clone()?;
    if input.frame.abs_diff(frame) > 1 {
        return None;
    }
    let texture = input.copy.upgrade()?;
    // SAFETY: the upgraded reference keeps the texture live.
    let desc = unsafe { texture.texture.GetDesc() };
    if (desc.Width, desc.Height) != size
        || !list.layout_now(&texture).is_some_and(|layout| holds(layout, ACCESS_SHADER_RESOURCE))
    {
        return None;
    }
    Some((input.resource, texture))
}

pub(crate) fn dispatched(list: &HostList, state: &mut crate::draw::State, hash: &str) {
    if hash != COMBINE || fill() <= 0.0 {
        return;
    }
    let (scene, ambiguous) = SCENE.with_borrow_mut(|target| std::mem::take(target));
    let Some(scene) = scene.filter(|_| !ambiguous).and_then(|s| s.copy.upgrade()) else { return };
    // SAFETY: the upgraded reference keeps the texture live.
    let desc = unsafe { scene.texture.GetDesc() };
    let size = (desc.Width, desc.Height);
    let frame = crate::frame::current();
    let Some((albedo_resource, albedo)) = readable(&ALBEDO, list, frame, size) else {
        static WARNED: Once = Once::new();
        WARNED.call_once(|| tracing::info!("ambient fill: waiting for matching readable G-buffer color"));
        return;
    };
    let bent = readable(&OCCLUSION, list, frame, size);
    let Some(host) = crate::host::host() else { return };
    let Some(pass) = Pass::get(&host.device) else { return };
    let Some(mean) = list.ambient_mean(host) else { return };

    const READ: u32 = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE.0 as u32;
    list.uses(albedo_resource as crate::object::This, &albedo, READ);
    if let Some((resource, texture)) = &bent {
        list.uses(*resource as crate::object::This, texture, READ);
    }
    if record(host, list, pass, &scene.texture, &albedo.texture, bent.as_ref().map(|(_, t)| &t.texture), &mean, size) {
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
    let cpu = |offset: u32| D3D12_CPU_DESCRIPTOR_HANDLE {
        ptr: page.cpu_start + ((start + offset) * page.step) as usize,
    };
    let gpu = D3D12_GPU_DESCRIPTOR_HANDLE { ptr: page.gpu_start + u64::from(start * page.step) };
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
    let constants = [fill().to_bits(), size.0 as u32, size.1, u32::from(bent.is_some())];
    let l = &list.list;
    crate::cardzones::own(list, "layer: ambient fill");
    // SAFETY: open list, live plane resources held by the list's texture uses,
    // per-list descriptors and mean buffer retained until GPU completion.
    unsafe {
        host.device.CreateShaderResourceView(albedo, Some(&read), cpu(0));
        if let Some(bent) = bent {
            host.device.CreateShaderResourceView(bent, Some(&bent_view), cpu(1));
        } else {
            host.device.CreateShaderResourceView(albedo, Some(&read), cpu(1));
        }
        host.device.CreateUnorderedAccessView(scene, None::<&ID3D12Resource>, Some(&write), cpu(2));
        l.ResourceBarrier(&[transition(mean, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)]);
        order(list, D3D12_BARRIER_SYNC_ALL_SHADING, D3D12_BARRIER_SYNC_COMPUTE_SHADING);
        l.SetDescriptorHeaps(&[Some(page.heap.clone())]);
        l.SetComputeRootSignature(&pass.root);
        l.SetComputeRoot32BitConstants(0, constants.len() as u32, constants.as_ptr().cast(), 0);
        l.SetComputeRootDescriptorTable(1, gpu);
        l.SetComputeRootUnorderedAccessView(2, mean.GetGPUVirtualAddress());
        l.SetPipelineState(&pass.average);
        l.Dispatch(1, 1, 1);
        order(list, D3D12_BARRIER_SYNC_COMPUTE_SHADING, D3D12_BARRIER_SYNC_COMPUTE_SHADING);
        l.SetPipelineState(&pass.fill);
        l.Dispatch(constants[1].div_ceil(8), constants[2].div_ceil(8), 1);
        order(list, D3D12_BARRIER_SYNC_COMPUTE_SHADING, D3D12_BARRIER_SYNC_ALL_SHADING);
        l.ResourceBarrier(&[transition(mean, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON)]);
    }
    true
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
            crate::host::root_param_constants(0, 4),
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
        let shader = |dxil: &'static [u8], source| {
            if dxil.is_empty() {
                crate::host::compile(source, s!("main"), s!("cs_5_1")).map(std::borrow::Cow::Owned)
            } else {
                Ok(std::borrow::Cow::Borrowed(dxil))
            }
        };
        let fill_code = shader(
            include_bytes!(concat!(env!("OUT_DIR"), "/ambient-fill.dxil")),
            include_str!("../shaders/ambient-fill.hlsl"),
        )?;
        let mean_code = shader(
            include_bytes!(concat!(env!("OUT_DIR"), "/ambient-average.dxil")),
            include_str!("../shaders/ambient-average.hlsl"),
        )?;
        // SAFETY: all descriptions and shader bytes live through creation.
        unsafe {
            let mut blob = None;
            D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None)?;
            let blob = blob.ok_or_else(windows::core::Error::empty)?;
            let root: ID3D12RootSignature = device.CreateRootSignature(
                0, std::slice::from_raw_parts(blob.GetBufferPointer().cast(), blob.GetBufferSize()))?;
            let pipeline = |code: &[u8]| device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                ..Default::default()
            });
            Ok(Self { fill: pipeline(&fill_code)?, average: pipeline(&mean_code)?, root })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;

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
