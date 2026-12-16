//! Deferred lighting inputs must be observed on cache hits, too. A staged
//! table may be bound many times after its original readable() call.
//! Track identities only. A weak entry cannot retain the old render allocation
//! across a resize, and a remembered guest address is never dereferenced here.

use super::{Input, ROLE, Role};
use crate::barriers::{ACCESS_SHADER_RESOURCE, holds};
use crate::descriptor::{self, Heap, View, stage};
use crate::host::HostList;
use crate::resource::HostTexture;
use larp_shader::ResourceType;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

pub(super) struct Count(AtomicU64);
impl Count {
    pub(super) const fn new() -> Self {
        Self(AtomicU64::new(0))
    }
    pub(super) fn add(&self) {
        self.0.fetch_add(1, Relaxed);
    }
    pub(super) fn add_many(&self, count: u64) {
        self.0.fetch_add(count, Relaxed);
    }
    pub(super) fn get(&self) -> u64 {
        self.0.load(Relaxed)
    }
}
pub(super) static COMBINES: Count = Count::new();
pub(super) static NO_TARGET: Count = Count::new();
pub(super) static NO_CONE: Count = Count::new();
pub(super) static RECOVERED: Count = Count::new();
pub(super) static RECORDED: Count = Count::new();
static UNSEEN: Count = Count::new();
static EXPIRED: Count = Count::new();
static STALE: Count = Count::new();
static SIZE: Count = Count::new();
static LAYOUT: Count = Count::new();
static REUSED: Count = Count::new();

pub(crate) fn log_inputs() {
    super::material::report();
    super::scatter::report();
    let combine = COMBINES.get();
    if combine == 0 {
        return;
    }
    tracing::info!(
        combine,
        applied = RECORDED.get(),
        cache_colour = RECOVERED.get(),
        rebound = REUSED.get(),
        no_target = NO_TARGET.get(),
        unseen = UNSEEN.get(),
        expired = EXPIRED.get(),
        stale = STALE.get(),
        wrong_size = SIZE.get(),
        not_readable = LAYOUT.get(),
        no_ao = NO_CONE.get(),
        "RDNA 1 steady lighting inputs"
    );
}

// Observe only a slot the shader actually names, with matching direction.
// In particular, never use an arbitrary colour-like texture from the heap.
fn interested(role: Role, kind: Option<ResourceType>) -> bool {
    matches!(
        (role, kind),
        (Role::Gather, Some(ResourceType::Srv))
            | (Role::Combine | Role::BentCones, Some(ResourceType::Uav))
    ) || matches!((role, kind), (Role::Atmosphere(i), Some(ResourceType::Uav)) if crate::pipeline::known_diffusion(i))
}

pub(crate) fn observe_table(
    live: &stage::Live,
    heap: &Heap,
    first: u32,
    slot: u8,
    named: &[Option<ResourceType>],
    words: &[u32],
) {
    let role = ROLE.get();
    if role == Role::None {
        return;
    }
    if !super::track_bindings() && !(matches!(role, Role::Combine | Role::Atmosphere(_)) && crate::pipeline::thin_haze()) {
        return;
    }
    for (i, (&kind, &word)) in named.iter().zip(words).enumerate() {
        if !interested(role, kind) {
            continue;
        }
        let Some(handle) = first.checked_add(i as u32).and_then(|k| heap.handle(k)) else {
            continue;
        };
        let Some(record) = descriptor::staged_record(handle) else {
            continue;
        };
        // A recycled slot, a changed record or a failed bind must not
        // cause us to sample a different texture. find() pins the slot
        // for the same live recording that built these words.
        if !stage::quick(&record).is_some_and(|q| q.texture && q.index == word) {
            continue;
        }
        let Some(taken) = stage::find(&record, live).filter(|t| t.index() == word) else {
            continue;
        };
        let Some(texture) = taken.texture() else {
            continue;
        };
        let view = texture.placed.as_ref().unwrap_or_else(|| taken.view());
        let (resource, unordered) = match (view, kind) {
            (View::Shader(r, _), Some(ResourceType::Srv)) => (*r, false),
            (View::Unordered(r, _, _), Some(ResourceType::Uav)) => (*r, true),
            _ => continue,
        };
        if let Some(copy) = &texture.side.copy {
            super::observe(resource, copy, unordered, Some((slot, i)));
        }
    }
}

// Leave room for concurrently recorded views and alternating targets.
// Do not keep extra surfaces resident and never copy pixels between frames.
const SLOTS: usize = 4;
pub(super) struct Recent(Mutex<[Option<Input>; SLOTS]>);

fn eligible(age: u64, sampled: bool, layout: Option<u32>) -> Result<(), &'static Count> {
    if age > 1 && !sampled {
        return Err(&STALE);
    }
    if !layout.is_some_and(|l| holds(l, ACCESS_SHADER_RESOURCE)) {
        return Err(&LAYOUT);
    }
    Ok(())
}

impl Recent {
    pub(super) const fn new() -> Self {
        Self(Mutex::new([const { None }; SLOTS]))
    }

    pub(super) fn remember(&self, input: Input, track: bool) -> bool {
        let mut slots = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if !track {
            slots[0] = Some(input);
            return false;
        }
        let pos = slots.iter().position(|entry| {
            entry
                .as_ref()
                .is_some_and(|old| old.resource == input.resource && old.copy.ptr_eq(&input.copy))
        });
        let fresh = pos.is_none_or(|i| slots[i].as_ref().unwrap().frame != input.frame);
        slots[..=pos.unwrap_or(SLOTS - 1)].rotate_right(1);
        slots[0] = Some(input);
        fresh
    }

    pub(super) fn readable(
        &self,
        list: &HostList,
        frame: u64,
        size: (u64, u32),
        track: bool,
    ) -> Result<(usize, Arc<HostTexture>), &'static Count> {
        let slots = self.0.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let mut why = None;
        let mut best = None;
        for input in slots.into_iter().flatten() {
            let Some(copy) = input.copy.upgrade() else {
                why.get_or_insert(&EXPIRED);
                continue;
            };
            // SAFETY: a live, upgraded texture.
            let desc = unsafe { copy.texture.GetDesc() };
            if (desc.Width, desc.Height) != size {
                why.get_or_insert(&SIZE);
                continue;
            }
            let age = input.frame.abs_diff(frame);
            let sampled = track && list.sampled_by_title(&copy);
            if let Err(reason) = eligible(age, sampled, list.layout_now(&copy)) {
                why.get_or_insert(reason);
                continue;
            }
            // A current gather takes priority over old bindings. For
            // simultaneous views, prefer the one read by this list.
            let priority = (age == 0, sampled, std::cmp::Reverse(age));
            if best.as_ref().is_none_or(|(key, _, _, _)| priority > *key) {
                best = Some((priority, input.resource, copy, age));
            }
        }
        let (_, resource, copy, age) = best.ok_or(why.unwrap_or(&UNSEEN))?;
        if age > 1 {
            REUSED.add();
        }
        Ok((resource, copy))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn replay_only_reads_the_matched_shader_direction() {
        use ResourceType::*;
        for r in [
            Role::Gather,
            Role::BentCones,
            Role::Combine,
            Role::None,
            Role::Atmosphere(1),
        ] {
            assert!(!interested(r, None));
            assert!(!interested(r, Some(Cbv)));
            assert_eq!(interested(r, Some(Srv)), r == Role::Gather);
            assert_eq!(
                interested(r, Some(Uav)),
                matches!(r, Role::BentCones | Role::Combine)
            );
        }
    }
    #[test]
    fn cached_inputs_need_freshness_or_a_current_read_and_always_a_readable_layout() {
        for age in [0, 1, 2, 1000] {
            for sampled in [false, true] {
                assert_eq!(eligible(age, sampled, Some(6)).is_ok(), sampled || age <= 1);
                for invalid in [None, Some(2), Some(3), Some(u32::MAX)] {
                    assert!(eligible(age, sampled, invalid).is_err());
                }
            }
        }
    }
    // Real D3D resources on the backing device. The in-memory list
    // models recording and deliberately does not submit any barriers.
    #[test]
    fn alternating_views_recover_live_reads_and_reject_wrong_or_retired_surfaces() {
        use crate::rdna1_check::{Gpu, resource};
        use windows::Win32::Graphics::{Direct3D12::*, Dxgi::Common::*};
        let gpu = Gpu::new(false);
        let make = |width| {
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: width,
                Height: 16,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: DXGI_FORMAT_R8G8B8A8_TYPELESS,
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
                6,
            ))
        };
        let (list, _) = crate::host::pix_test_support::mock_host_list();
        let bank = Recent::new();
        let remember = |copy: &Arc<HostTexture>, resource, frame| {
            bank.remember(
                Input {
                    resource,
                    copy: Arc::downgrade(copy),
                    frame,
                },
                true,
            );
        };
        let current = make(32);
        let other = make(64);
        remember(&current, 100, 1);
        remember(&other, 200, 1);
        let pick = |frame, width| {
            bank.readable(&list, frame, (width, 16), true)
                .ok()
                .map(|p| p.0)
        };
        assert_eq!(pick(1, 32), Some(100));
        assert_eq!(pick(1, 64), Some(200));
        assert_eq!(pick(1, 96), None);
        assert_eq!(pick(8, 32), None, "expired sighting");
        list.uses(std::ptr::null_mut(), &current, 0x40);
        assert_eq!(pick(8, 32), None, "ambient reads cannot refresh themselves");
        list.uses(std::ptr::null_mut(), &current, 0xc0);
        for frame in 9..=80 {
            assert_eq!(pick(frame, 32), Some(100), "title SRV read was lost");
        }
        let (another_list, _) = crate::host::pix_test_support::mock_host_list();
        assert!(bank.readable(&another_list, 80, (32, 16), true).is_err());
        // A fresh, same-sized material must displace an old list read.
        let fresh = make(32);
        remember(&fresh, 300, 80);
        assert_eq!(pick(80, 32), Some(300));
        drop(fresh);
        list.stated(&current, [0; 6], 3, true);
        assert_eq!(pick(81, 32), None, "explicit write layout must win");
        drop(other);
        assert_eq!(pick(1, 64), None, "weak slot kept retired input alive");
    }

    #[test]
    fn history_deduplicates_without_crossing_legacy_profiles() {
        let bank = Recent::new();
        let input = |resource, frame| Input {
            resource,
            frame,
            copy: std::sync::Weak::new(),
        };
        assert!(bank.remember(input(42, 3), true));
        assert!(!bank.remember(input(42, 3), true));
        for i in 1..=3 {
            bank.remember(input(i, 4), true);
        }
        assert!(bank.remember(input(42, 5), true));
        assert_eq!(
            bank.0
                .lock()
                .unwrap()
                .each_ref()
                .map(|v| v.as_ref().unwrap().resource),
            [42, 3, 2, 1]
        );
        let legacy = Recent::new();
        for i in 1..=5 {
            legacy.remember(input(i, 4), false);
        }
        assert_eq!(legacy.0.lock().unwrap().iter().flatten().count(), 1);
    }
}
