//! Keep the material read next to the actual FinalGather SRV use. In the
//! two lighting traces, looking up the colour layout again at deferred
//! combine could lose most of the passes in a room. Lists can be recorded
//! in a different order from submission. Pass pixels through a private UAV
//! in GPU order. It is tagged, cleared on use and never a title allocation.

pub(super) mod gpu;
pub(super) mod samples;
pub(crate) mod scatter;

use super::inputs::Count;
use super::{exposure, order};
use crate::barriers::{ACCESS_SHADER_RESOURCE, holds};
use crate::host::HostList;
use crate::resource::HostTexture;
use std::cell::RefCell;
use std::sync::{Arc, Mutex, Once, OnceLock, Weak};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

static GATHERS: Count = Count::new();
static COPIED: Count = Count::new();
static NO_COLOUR: Count = Count::new();
static CONFLICT: Count = Count::new();
static NO_AO: Count = Count::new();
static COMBINES: Count = Count::new();
static RECORDED: Count = Count::new();
static NO_TARGET: Count = Count::new();
static FAILED: Count = Count::new();

pub(super) fn report() {
    samples::report();
    if GATHERS.get() + COMBINES.get() == 0 {
        return;
    }
    tracing::info!(
        gather = GATHERS.get(),
        captured = COPIED.get(),
        no_colour = NO_COLOUR.get(),
        conflict = CONFLICT.get(),
        no_ao = NO_AO.get(),
        combine = COMBINES.get(),
        recorded = RECORDED.get(),
        no_target = NO_TARGET.get(),
        failed = FAILED.get(),
        "RDNA 1 Relight commands"
    );
}

#[derive(Default)]
struct Slot {
    value: Option<Weak<HostTexture>>,
    ambiguous: bool,
}

impl Slot {
    fn see(&mut self, copy: &Arc<HostTexture>) {
        let here = Arc::downgrade(copy);
        if self.value.as_ref().is_some_and(|old| !old.ptr_eq(&here)) {
            self.ambiguous = true;
        }
        self.value = Some(here);
    }
    fn take(self) -> Option<Arc<HostTexture>> {
        if self.ambiguous {
            return None;
        }
        self.value?.upgrade()
    }
}

thread_local! {
    static INPUTS: RefCell<[Slot;2]> = RefCell::default();
}

pub(super) fn begin() {
    INPUTS.with_borrow_mut(|v| *v = Default::default());
}

pub(super) fn observe(copy: &Arc<HostTexture>, format: DXGI_FORMAT, replay: Option<(u8, usize)>) {
    // An exact gather SRV, not a previous observation from another stage.
    // Only the cones bound by the gather itself can supply occlusion.
    let slot = match format {
        DXGI_FORMAT_R8G8B8A8_TYPELESS => 0,
        DXGI_FORMAT_R10G10B10A2_TYPELESS | DXGI_FORMAT_R10G10B10A2_UNORM
            if replay == Some((0, 100)) =>
        {
            1
        }
        _ => return,
    };
    INPUTS.with_borrow_mut(|v| v[slot].see(copy));
}

fn size(copy: &HostTexture) -> Option<[u32; 2]> {
    // SAFETY: live texture, already checked for a single 2D subresource.
    let d = unsafe { copy.texture.GetDesc() };
    let w = u32::try_from(d.Width).ok()?;
    (copy.shape() == [1, 1, 1] && w > 0 && d.Height > 0 && w <= 8184 && d.Height <= 8192)
        .then_some([w, d.Height])
}

fn can_sample(list: &HostList, copy: &Arc<HostTexture>) -> bool {
    list.sampled_by_title(copy)
        && list
            .local_layout(copy)
            .is_none_or(|l| holds(l, ACCESS_SHADER_RESOURCE))
}

// The one active view size owns its image. A resize drops the cache
// reference. In-flight lists hold the old image through their own fences.
// Either side can be recorded first. GPU command order and the per-pixel
// tag, not CPU timing, determine whether there is a matching material.
#[derive(Default)]
struct Scratch(Option<([u32; 2], Arc<HostTexture>)>);

impl Scratch {
    fn get(
        &mut self,
        device: &ID3D12Device,
        size: [u32; 2],
    ) -> windows::core::Result<Arc<HostTexture>> {
        if let Some((old, copy)) = &self.0
            && *old == size
        {
            return Ok(copy.clone());
        }
        let copy = gpu::scratch(device, size)?;
        self.0 = Some((size, copy.clone()));
        Ok(copy)
    }
}

fn record(
    list: &HostList,
    state: &mut crate::draw::State,
    size: [u32; 2],
    step: gpu::Step<'_>,
) -> bool {
    static MATERIAL: Mutex<Scratch> = Mutex::new(Scratch(None));
    let Some(host) = crate::host::host() else {
        return false;
    };
    let work = MATERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&host.device, size);
    let Ok(work) = work else {
        static WARNED: Once = Once::new();
        WARNED.call_once(|| tracing::warn!(?size, "RDNA 1 Relight: image allocation failed"));
        return false;
    };
    issue(list, state, size, &work, step)
}

fn issue(
    list: &HostList,
    state: &mut crate::draw::State,
    size: [u32; 2],
    work: &Arc<HostTexture>,
    step: gpu::Step<'_>,
) -> bool {
    let Some(host) = crate::host::host() else {
        return false;
    };
    let Some(pass) = gpu::Pass::get(&host.device) else {
        return false;
    };
    let mut descriptors = list
        .clear_uav_descriptors
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Ok((page, start)) = descriptors.allocate_span(&host.device, gpu::VIEWS) else {
        return false;
    };
    let cpu = page.cpu_start + (start * page.step) as usize;
    let gpu = D3D12_GPU_DESCRIPTOR_HANDLE {
        ptr: page.gpu_start + u64::from(start * page.step),
    };
    let tag = (crate::frame::current() as u32).wrapping_add(1).max(1);
    list.lighting_scratch(work);
    crate::cardzones::own(
        list,
        match step {
            gpu::Step::Capture(..) => "layer: capture material",
            gpu::Step::Light(..) => "layer: material lighting",
            gpu::Step::Before(..) => "layer: before scattering",
            gpu::Step::After(..) => "layer: limit added scattering",
        },
    );
    order(
        list,
        D3D12_BARRIER_SYNC_ALL_SHADING,
        D3D12_BARRIER_SYNC_COMPUTE_SHADING,
    );
    // SAFETY: title inputs are those of the adjacent bound dispatch.
    // The list pins the work image, title views and descriptor page.
    unsafe {
        pass.dispatch(
            &host.device,
            &list.list,
            &page.heap,
            cpu,
            gpu,
            page.step,
            size,
            tag,
            &work.texture,
            step,
        );
    }
    order(
        list,
        D3D12_BARRIER_SYNC_COMPUTE_SHADING,
        D3D12_BARRIER_SYNC_ALL_SHADING,
    );
    drop(descriptors);
    if matches!(step, gpu::Step::Light(..) | gpu::Step::After(..)) && samples::wanted(size, tag) {
        samples::record(
            host,
            list,
            &work.texture,
            size[0],
            tag,
            matches!(step, gpu::Step::After(..)),
        );
    }
    state.after_foreign(list);
    true
}

pub(super) fn gather(list: &HostList, state: &mut crate::draw::State) {
    GATHERS.add();
    let [colour, cones] = INPUTS.with_borrow_mut(std::mem::take);
    let Some(colour) = colour.take() else {
        NO_COLOUR.add();
        return;
    };
    let Some(dim) = size(&colour).filter(|_| can_sample(list, &colour)) else {
        CONFLICT.add();
        return;
    };
    let cones = cones
        .take()
        .filter(|c| size(c) == Some(dim) && can_sample(list, c));
    if cones.is_none() {
        NO_AO.add();
    }
    let step = gpu::Step::Capture(&colour.texture, cones.as_ref().map(|c| &c.texture));
    if record(list, state, dim, step) {
        COPIED.add();
        static FIRST: Once = Once::new();
        FIRST.call_once(|| {
            tracing::info!(
                ?dim,
                ao = cones.is_some(),
                "RDNA 1 Relight: material captured at FinalGather"
            )
        });
    } else {
        FAILED.add();
    }
}

pub(super) fn combine(
    list: &HostList,
    state: &mut crate::draw::State,
    scene: Option<Arc<HostTexture>>,
) {
    COMBINES.add();
    let Some(scene) = scene else {
        NO_TARGET.add();
        return;
    };
    let Some(dim) = size(&scene) else {
        NO_TARGET.add();
        return;
    };
    if record(
        list,
        state,
        dim,
        gpu::Step::Light(&scene.texture, exposure::relight_minimum()),
    ) {
        RECORDED.add();
        crate::comparison::note(crate::comparison::LIGHT, 1);
        static FIRST: Once = Once::new();
        FIRST.call_once(|| {
            tracing::info!(?dim, "RDNA 1 Relight: reading the private material image")
        });
    } else {
        FAILED.add();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rdna1_check::{Gpu, resource};

    #[test]
    fn only_the_current_gather_may_supply_the_material() {
        let gpu = Gpu::new(false);
        let make = |format| {
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: 32,
                Height: 16,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                ..Default::default()
            };
            Arc::new(HostTexture::for_input_test(
                resource(
                    &gpu.device,
                    D3D12_HEAP_TYPE_DEFAULT,
                    &desc,
                    D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                ),
                3,
            ))
        };
        let a = make(DXGI_FORMAT_R8G8B8A8_TYPELESS);
        let b = make(DXGI_FORMAT_R8G8B8A8_TYPELESS);
        let ao = make(DXGI_FORMAT_R10G10B10A2_UNORM);
        let observe_rgb = |c| observe(c, DXGI_FORMAT_R8G8B8A8_TYPELESS, None);
        let take = || INPUTS.with_borrow_mut(std::mem::take);
        begin();
        observe_rgb(&a);
        observe_rgb(&b);
        assert!(take().into_iter().next().unwrap().take().is_none());
        observe_rgb(&b);
        begin();
        observe_rgb(&a);
        observe_rgb(&a);
        observe(&ao, DXGI_FORMAT_R10G10B10A2_UNORM, Some((1, 100)));
        let [c, o] = take();
        assert!(Arc::ptr_eq(&a, &c.take().unwrap()) && o.take().is_none());
        observe(&ao, DXGI_FORMAT_R10G10B10A2_UNORM, Some((0, 100)));
        let [c, o] = take();
        assert!(c.take().is_none() && Arc::ptr_eq(&ao, &o.take().unwrap()));

        let (list, _) = crate::host::pix_test_support::mock_host_list();
        assert!(!can_sample(&list, &a));
        list.uses(std::ptr::null_mut(), &a, 0x40);
        assert!(!can_sample(&list, &a), "our read alone is insufficient");
        list.uses(std::ptr::null_mut(), &a, 0xc0);
        assert_eq!(
            list.layout_now(&a),
            Some(3),
            "last submitted layout is stale"
        );
        assert!(can_sample(&list, &a), "read the live gather binding");
        list.stated(&a, [0; 6], 3, true);
        assert!(!can_sample(&list, &a), "a conflicting local barrier wins");
        list.stated(&a, [0; 6], 6, false);
        assert!(can_sample(&list, &a));
        let (other, _) = crate::host::pix_test_support::mock_host_list();
        assert!(!can_sample(&other, &a));
        let mut bank = Scratch::default();
        let s = bank.get(&gpu.device, [32, 16]).unwrap();
        let weak = Arc::downgrade(&s);
        assert!(Arc::ptr_eq(&s, &bank.get(&gpu.device, [32, 16]).unwrap()));
        list.lighting_scratch(&s);
        drop(s);
        let resized = bank.get(&gpu.device, [64, 16]).unwrap();
        assert!(!Arc::ptr_eq(&resized, &weak.upgrade().unwrap()));
        drop(list);
        assert!(weak.upgrade().is_none(), "old image leaked after reset");
    }
}
