//! Bracket *only* a known diffusion program writing the same FP16 UAV
//! as the deferred combine. No assumption about other outputs, partial
//! dispatches, unused tiles or the previous contents of another target.
//! If any identity check fails, leave the entire title dispatch alone.

use super::*;
use crate::ambient::Role;
use crate::draw::State;
use crate::pipeline::host::HostPipeline;

static CHECKED: Count = Count::new();
static MATCHED: Count = Count::new();
static FILTERED: Count = Count::new();
static NO_COLOUR: Count = Count::new();
static NO_MATCH: Count = Count::new();
static MISMATCH: Count = Count::new();
static SCRATCH: Mutex<Scratch> = Mutex::new(Scratch(None));
static DEFERRED: Mutex<Option<(Weak<HostTexture>, u64)>> = Mutex::new(None);
thread_local! {
    static BOUND:RefCell<Slot>=RefCell::default();
}

pub(in crate::ambient) fn report() {
    if CHECKED.get() == 0 {
        return;
    }
    tracing::info!(
        checked = CHECKED.get(),
        matched = MATCHED.get(),
        filtered = FILTERED.get(),
        no_scene = NO_COLOUR.get(),
        different_target = NO_MATCH.get(),
        aborted = MISMATCH.get(),
        "RDNA 1 in-place scattering commands"
    );
}

pub(in crate::ambient) fn remember(scene: &Weak<HostTexture>, frame: u64) {
    *DEFERRED.lock().unwrap_or_else(|e| e.into_inner()) = Some((scene.clone(), frame));
}

pub(in crate::ambient) fn begin() {
    BOUND.with_borrow_mut(|s| *s = Slot::default());
}

pub(in crate::ambient) fn observe(copy: &Arc<HostTexture>, format: DXGI_FORMAT) {
    if format == DXGI_FORMAT_R16G16B16A16_FLOAT {
        BOUND.with_borrow_mut(|s| s.see(copy));
    }
}

fn eligible(
    list: &HostList,
    scene: &Arc<HostTexture>,
    deferred: &Option<(Weak<HostTexture>, u64)>,
    frame: u64,
) -> bool {
    deferred.as_ref().is_some_and(|(weak, when)| {
        when.abs_diff(frame) <= 1 && weak.ptr_eq(&Arc::downgrade(scene))
    }) && list.last_use(scene) == Some(D3D12_RESOURCE_STATE_UNORDERED_ACCESS.0 as u32)
        && list.local_layout(scene).is_none_or(|layout| {
            layout == crate::barriers::LAYOUT_COMMON || crate::barriers::is_uav_layout(layout)
        })
}

pub(crate) struct Bracket {
    dim: [u32; 2],
    work: Arc<HostTexture>,
    scene: Arc<HostTexture>,
}

pub(crate) fn before(list: &HostList, state: &mut State, p: &HostPipeline) -> Option<Bracket> {
    let stage = p.stages.first()?;
    let Role::Atmosphere(i) = stage.lighting_role else {
        return None;
    };
    if !crate::pipeline::known_diffusion(i)
        || !crate::pipeline::thin_haze()
        || super::super::fill() <= 0.0
    {
        return None;
    }
    CHECKED.add();
    let Some(scene) = BOUND.with_borrow_mut(std::mem::take).take() else {
        NO_COLOUR.add();
        return None;
    };
    let last = DEFERRED.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if !eligible(list, &scene, &last, crate::frame::current()) {
        NO_MATCH.add();
        return None;
    }
    let dim = size(&scene)?;
    MATCHED.add();
    let host = crate::host::host()?;
    let work = SCRATCH
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&host.device, dim)
        .ok()?;
    issue(list, state, dim, &work, gpu::Step::Before(&scene.texture)).then_some(Bracket {
        dim,
        work,
        scene,
    })
}

impl Bracket {
    pub(crate) fn finish(self, list: &HostList, state: &mut State) {
        // The private read changed root state. draw.rs rebound the title
        // exactly once. Its second bind must still name the same target.
        if !BOUND
            .with_borrow_mut(std::mem::take)
            .take()
            .is_some_and(|c| Arc::ptr_eq(&c, &self.scene))
        {
            MISMATCH.add();
            return;
        }
        if issue(
            list,
            state,
            self.dim,
            &self.work,
            gpu::Step::After(&self.scene.texture),
        ) {
            FILTERED.add();
            crate::comparison::note(crate::comparison::HAZE, 1);
            static FIRST: Once = Once::new();
            FIRST.call_once(||tracing::info!(size=?self.dim,"RDNA 1 thin haze: limiting blue light added by in-place scattering"));
        } else {
            MISMATCH.add();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rdna1_check::{Gpu, resource};

    #[test]
    fn only_the_matching_current_deferred_write_can_be_filtered() {
        let gpu = Gpu::new(false);
        let make = || {
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: 16,
                Height: 16,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                ..Default::default()
            };
            Arc::new(HostTexture::for_input_test(
                resource(
                    &gpu.device,
                    D3D12_HEAP_TYPE_DEFAULT,
                    &desc,
                    D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                ),
                3,
            ))
        };
        let scene = make();
        let other = make();
        let old = Some((Arc::downgrade(&scene), 26));
        let (list, _) = crate::host::pix_test_support::mock_host_list();
        assert!(!eligible(&list, &scene, &old, 26));
        list.uses(std::ptr::null_mut(), &scene, 0x8);
        assert!(eligible(&list, &scene, &old, 27));
        assert!(!eligible(&list, &scene, &old, 28));
        assert!(!eligible(&list, &scene, &None, 26));
        list.uses(std::ptr::null_mut(), &other, 0x8);
        assert!(!eligible(&list, &other, &old, 26));
        list.stated(&scene, [0; 6], 6, false);
        assert!(!eligible(&list, &scene, &old, 26));
        begin();
        observe(&scene, DXGI_FORMAT_R16G16B16A16_FLOAT);
        observe(&other, DXGI_FORMAT_R16G16B16A16_FLOAT);
        assert!(BOUND.with_borrow_mut(std::mem::take).take().is_none());
        observe(&scene, DXGI_FORMAT_R16G16B16A16_FLOAT);
        begin();
        assert!(BOUND.with_borrow_mut(std::mem::take).take().is_none());
    }
}
