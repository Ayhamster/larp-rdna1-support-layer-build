//! Exposure limits for the no-ray-query lighting path. The shader identity,
//! table entry and two limits are from LumeGX-RDNA1 16bdc88e, exposure.rs.
//! Use a private view for this pixel stage. The title's bytes, shared
//! descriptor and any other bind of its table must stay unchanged.
use std::sync::Once;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use crate::descriptor::{View, host::HostHeap};
use crate::host::HostList;

const CALCULATE: &str = "00fae01469d3945d"; // PS_CalculateExposure_396dfccc
pub(crate) const ENTRY: usize = 5;
const LIMITS: usize = 1056;
const MIN_BYTES: usize = LIMITS + 16;
const MAX_BYTES: usize = 65536;
const CEILING: f32 = 3.0;
// One more stop of highlight headroom where exposure would open over
// volumetric light alone. Pair with material fill before tone mapping.
const STEADY_CEILING: f32 = 2.0;

pub(crate) fn matches(stage: &str, hash: &str) -> bool {
    stage == "pixel" && hash == CALCULATE
}

// The program permits either order. Only accept a plausible auto-exposure
// range, never a manual/fixed exposure or an unknown layout.
fn limit(block: &mut [u8], ceiling: f32) -> Option<f32> {
    if !(MIN_BYTES..=MAX_BYTES).contains(&block.len()) || !block.len().is_multiple_of(4) {
        return None;
    }
    let read = |offset| f32::from_le_bytes(block[offset..offset + 4].try_into().unwrap());
    let a = read(LIMITS);
    let b = read(LIMITS + 4);
    let (low, high, pos) = if a <= b {
        (a, b, LIMITS + 4)
    } else {
        (b, a, LIMITS)
    };
    if !(-20.0..=-0.125).contains(&low) || !(0.0..=6.0).contains(&high) {
        return None;
    }
    if high > ceiling {
        block[pos..pos + 4].copy_from_slice(&ceiling.to_le_bytes());
    }
    Some(high)
}

// New or unrecognised scenes start at the conservative 6 EV minimum.
// Bring up the material floor over several successful binds, once per
// frame, even if multiple lists record the exposure pass concurrently.
static SEEN: AtomicU64 = AtomicU64::new(0);
const RAMP: u64 = 16;
fn advance(state: u64, frame: u64) -> u64 {
    let last = state >> 8;
    if state != 0 && frame <= last {
        return state;
    }
    let n = (remaining(state, frame) + 1).min(RAMP);
    (frame << 8) | n
}

// A missing bind must not cut the light abruptly. Tolerate two frames
// of recording skew, then wind the estimate down in eight small steps.
fn remaining(state: u64, frame: u64) -> u64 {
    let missed = frame.abs_diff(state >> 8).saturating_sub(2);
    (state & 255).saturating_sub(missed.saturating_mul(2))
}

fn weight(state: u64, frame: u64) -> f32 {
    remaining(state, frame) as f32 / RAMP as f32
}

pub(super) fn floor(t: f32) -> f32 {
    0.14 * (1.0 / 64.0 + (1.0 / 8.0 - 1.0 / 64.0) * t)
}

pub(super) fn minimum() -> f32 {
    floor(weight(SEEN.load(Relaxed), crate::frame::current()))
}

pub(super) fn steady_floor(t: f32) -> f32 {
    // Only the confirmed private view permits the stronger floor. The
    // visible target stays at Daylight's 0.14 even as the extra stop
    // reduces the contribution of haze. The floor has no window tint.
    let t = t * t * (3.0 - 2.0 * t);
    0.14 * (1.0 / 64.0 + (2f32.powf(-STEADY_CEILING) - 1.0 / 64.0) * t)
}

pub(super) fn steady_minimum() -> f32 {
    steady_floor(weight(SEEN.load(Relaxed), crate::frame::current()))
}

// Relight estimates reflected light from the current material only. Keep
// the same ceiling and slow confirmation as Steady, with a higher neutral
// target for surfaces with no direct illumination.
pub(super) fn relight_minimum() -> f32 {
    steady_minimum() * (0.22 / 0.14)
}

static CHECKED: AtomicU64 = AtomicU64::new(0);
static LIMITED_COUNT: AtomicU64 = AtomicU64::new(0);

pub(crate) fn counts() -> (u64, u64) {
    (CHECKED.load(Relaxed), LIMITED_COUNT.load(Relaxed))
}

fn confirmed() {
    CHECKED.fetch_add(1, Relaxed);
    let frame = crate::frame::current();
    let _ = SEEN.fetch_update(Relaxed, Relaxed, |old| Some(advance(old, frame)));
}

#[cold]
pub(crate) fn private_view(
    list: &HostList,
    heap: &HostHeap,
    table: u64,
    original: u32,
    allocate: impl FnOnce() -> Option<u32>,
) -> Option<u32> {
    let ceiling = match super::lighting() {
        super::Lighting::Steady | super::Lighting::Relight => STEADY_CEILING,
        super::Lighting::Daylight => CEILING,
        _ => return None,
    };
    static BOUND: Once = Once::new();
    BOUND.call_once(|| tracing::info!("material lighting: checking exposure constants"));
    let View::Constant(address, size) =
        crate::descriptor::view(table.checked_add(ENTRY as u64 * 32)?)?
    else {
        return None;
    };
    let len = size as usize;
    // Only constants announced in the CPU-fed heap can be snapshotted.
    // GPU-produced data and stale / unrecognised table words stay in place.
    if !(MIN_BYTES..=MAX_BYTES).contains(&len)
        || !len.is_multiple_of(4)
        || !crate::heapfeed::holds(address, u64::from(size))
        || original != (larp_shader::emit::CONSTANTS_IN_HEAP | heap.heap_view(address, size)?)
    {
        return None;
    }
    let mut snapshot = vec![0; len];
    if !crate::host::read_into(address as *const u8, &mut snapshot) {
        return None;
    }
    let upper = limit(&mut snapshot, ceiling)?;
    if upper <= ceiling {
        static UNCHANGED: Once = Once::new();
        UNCHANGED.call_once(|| {
            tracing::info!(
                upper,
                "material lighting: verified exposure range, existing limit retained"
            )
        });
        confirmed();
        return None;
    }
    let (buffer, offset, _, to) = list.scratch_view(u64::from(size))?;
    let index = allocate()?;
    // SAFETY: the returned scratch range is disjoint from the Vec and
    // held by this list through submission. Copy just the validated view.
    unsafe { std::ptr::copy_nonoverlapping(snapshot.as_ptr(), to, len) };
    heap.raw_at(index, &buffer, offset, u64::from(size));
    static LIMITED: Once = Once::new();
    LIMITED.call_once(|| {
        tracing::info!(
            upper,
            ceiling,
            "material lighting: limiting exposure on a private view"
        )
    });
    confirmed();
    LIMITED_COUNT.fetch_add(1, Relaxed);
    Some(index)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(a: f32, b: f32) -> Vec<u8> {
        let mut data = vec![0xab; MIN_BYTES];
        data[LIMITS..LIMITS + 4].copy_from_slice(&a.to_le_bytes());
        data[LIMITS + 4..LIMITS + 8].copy_from_slice(&b.to_le_bytes());
        data
    }

    #[test]
    fn only_the_exposure_upper_bound_can_change() {
        assert!(matches("pixel", CALCULATE));
        assert!(!matches("compute", CALCULATE));
        assert!(!matches("pixel", "different"));
        for (a, b) in [(-12.9, 6.0), (4.0, -3.0), (-1.0, 3.0), (1.5, -10.0)] {
            let mut bytes = block(a, b);
            assert_eq!(limit(&mut bytes, CEILING), Some(a.max(b)));
            assert_eq!(bytes, block(a.min(CEILING), b.min(CEILING)));
        }
    }

    #[test]
    fn unexpected_or_incomplete_constants_are_left_alone() {
        for (a, b) in [
            (f32::NAN, 3.0),
            (1.0, 6.0),
            (6.0, 6.0),
            (-5.0, 7.0),
            (-25.0, 5.0),
            (-5.0, f32::INFINITY),
            (-2.0, -1.0),
        ] {
            let mut bytes = block(a, b);
            assert_eq!(limit(&mut bytes, CEILING), None);
            assert_eq!(bytes, block(a, b));
        }
        for len in [0, LIMITS, MIN_BYTES - 4, MIN_BYTES + 1, MAX_BYTES + 4] {
            let mut bytes = block(-12.9, 6.0);
            bytes.resize(len, 0);
            assert_eq!(limit(&mut bytes, CEILING), None);
        }
    }

    #[test]
    fn steady_ceiling_does_not_step_between_the_two_logged_ranges() {
        for a in [3.0, 6.0, 3.0, 6.0] {
            let mut data = block(-10.0, a);
            assert_eq!(limit(&mut data, STEADY_CEILING), Some(a));
            assert_eq!(data, block(-10.0, 2.0));
        }
        let mut outside = block(1.0, -10.0);
        assert_eq!(limit(&mut outside, STEADY_CEILING), Some(1.0));
        assert_eq!(outside, block(1.0, -10.0));
        assert_eq!(steady_floor(0.0) * 64.0, floor(0.0) * 64.0);
        assert_eq!(steady_floor(1.0) * 4.0, floor(1.0) * 8.0);
    }

    #[test]
    fn brighter_floor_requires_recent_confirmed_exposure() {
        assert_eq!(weight(0, 0), 0.0);
        let mut s = 0;
        for f in 100..100 + RAMP {
            s = advance(s, f);
            assert_eq!(advance(s, f), s);
            assert_eq!(advance(s, f - 1), s);
            assert_eq!(weight(s, f + 1), (f - 99) as f32 / RAMP as f32);
        }
        assert_eq!(weight(advance(s, 116), 117), 1.0);
        assert_eq!(weight(s, 117), 1.0);
        assert_eq!(weight(s, 118), 0.875);
        assert_eq!(weight(advance(s, 118), 118), 0.9375);
        assert_eq!(weight(s, 125), 0.0);
        assert_eq!(weight(advance(s, 126), 126), 1.0 / RAMP as f32);
        assert_eq!(floor(0.0) * 64.0, floor(1.0) * CEILING.exp2());
    }
}
