//! Bounded admission and retry handling for the Windows RX 5700 XT profile.
//! Adapted from the category / pool split and refusal backoff in VODKA
//! bd9b7c28. Sample Windows outside both locks. Only the allocator changes
//! its limit, under the title lock, never below the live bytes.
use super::{Locked, PAGE};
use std::cell::Cell;
use std::sync::atomic::{
    AtomicBool, AtomicU64,
    Ordering::{AcqRel, Acquire, Release},
};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

pub(super) const TARGET: u64 = 2650 << 20;
const STEP: u64 = 64 << 20;
const MAX_RESERVE: u64 = 384 << 20;
static ENABLED: AtomicBool = AtomicBool::new(false);
static MAX: AtomicU64 = AtomicU64::new(0);
static NEXT: AtomicU64 = AtomicU64::new(0);

pub(super) fn enable(value: bool) {
    ENABLED.store(value, Release);
}
pub(super) fn enabled() -> bool {
    ENABLED.load(Acquire)
}

pub(super) fn eligible(tuned: bool, automatic: bool, physical: u64, process: u64) -> bool {
    tuned && automatic && (7 << 30..9 << 30).contains(&physical) && process >= 6 << 30
}

pub(super) fn arm(native: u64) {
    let max = (TARGET + MAX_RESERVE).min(native) & !(PAGE as u64 - 1);
    if max > TARGET {
        MAX.store(max, Release);
        tracing::info!(
            target_mib = TARGET >> 20,
            maximum_mib = max >> 20,
            "RDNA 1 streaming: adaptive scene reserve enabled"
        );
    }
}

// One step per regular renderer report, only after refusals and while both
// Windows budgets have room. The lower texture category limits never move.
fn next(current: u64, max: u64, refused: u64, room: u64, commit: u64) -> u64 {
    if commit < 4 << 30 || room < STEP {
        return current.saturating_sub(STEP).max(TARGET);
    }
    if refused > 0 && commit >= 6 << 30 {
        return (current + STEP).min(max);
    }
    current
}

// Free space in already committed texture heaps is reusable, but may
// be fragmented. Keep a whole heap in reserve and credit at most one
// step. Do not grow at all when over the card's working target.
fn card_room(target: u64, used: u64, free: u64) -> u64 {
    if used > target {
        return 0;
    }
    target - used + free.saturating_sub(STEP).min(STEP)
}

pub(super) fn sample(refused: u64) {
    let max = MAX.load(Acquire);
    if max == 0 {
        return;
    }
    let (used, current) = super::title_use();
    let room = crate::cardmem::last_figures().map_or(0, |f| {
        let spare = crate::texheap::bytes().map_or(0, |[heaps, taken]| heaps.saturating_sub(taken));
        card_room(f.target(), f.used, spare)
    });
    let commit = crate::host::system_commit().map_or(0, |(used, limit)| limit.saturating_sub(used));
    let proposed = next(current, max, refused, room, commit);
    NEXT.store(if proposed == current { 0 } else { proposed }, Release);
    if refused != 0 || current != proposed {
        tracing::info!(
            refused,
            used_mib = used >> 20,
            pool_mib = current >> 20,
            requested_mib = proposed >> 20,
            card_room_mib = room >> 20,
            commit_room_mib = commit >> 20,
            "RDNA 1 streaming: scene reserve"
        );
    }
}

pub(super) fn apply(t: &Locked) {
    if NEXT.load(Acquire) == 0 {
        return;
    }
    let pending = NEXT.swap(0, AcqRel);
    if pending == 0 {
        return;
    }
    // Return a whole step only when it is free, keeping another step
    // available to reduce oscillation at a busy streaming boundary.
    if admit(pending, t.budget(), t.used()) {
        // SAFETY: the title lock protects the same live pool counter as
        // Locked::budget. Every limit is a multiple of a complete page.
        unsafe { (t.0.budget as *mut u64).write_volatile(pending) };
    }
}

fn admit(pending: u64, current: u64, used: u64) -> bool {
    pending > current || pending >= used.saturating_add(STEP)
}

const BURST: u32 = 64;
thread_local! {
    static RETRIES: Cell<(u64, u32)> = const { Cell::new((0,0)) };
}
static RELEASES: AtomicU64 = AtomicU64::new(0);
static WAITING: AtomicU64 = AtomicU64::new(0);
static SPACE: (Mutex<()>, Condvar) = (Mutex::new(()), Condvar::new());

fn streak((last, n): (u64, u32), epoch: u64, success: bool) -> (u64, u32) {
    let count = if success {
        0
    } else if epoch != last {
        1
    } else {
        (n % BURST) + 1
    };
    (epoch, count)
}

pub(super) fn completed(success: bool) {
    let epoch = RELEASES.load(Acquire);
    let retries = streak(RETRIES.get(), epoch, success);
    RETRIES.set(retries);
    if retries.1 != BURST {
        return;
    }
    // Do not park the frame loop, or a worker while it holds a pager
    // lock. A release between the previous refusal and this wait wins.
    if crate::host::thread_id() == crate::frame::origin_thread() {
        std::thread::yield_now();
        return;
    }
    let lock = SPACE.0.lock().unwrap_or_else(|e| e.into_inner());
    WAITING.fetch_add(1, AcqRel);
    let _wait = SPACE
        .1
        .wait_timeout_while(lock, Duration::from_millis(1), |_| {
            RELEASES.load(Acquire) == epoch
        });
    WAITING.fetch_sub(1, AcqRel);
}

pub(super) fn freed() {
    RELEASES.fetch_add(1, Release);
    if WAITING.load(Acquire) != 0 {
        let _lock = SPACE.0.lock().unwrap_or_else(|e| e.into_inner());
        SPACE.1.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_caps_and_other_cards_never_borrow() {
        assert!(eligible(true, true, 8 << 30, 6400 << 20));
        assert!(!eligible(true, false, 8 << 30, 6400 << 20));
        assert!(!eligible(false, true, 8 << 30, 6400 << 20));
        assert!(!eligible(true, true, 6 << 30, 6100 << 20));
        assert!(!eligible(true, true, 8 << 30, 5900 << 20));
    }
    #[test]
    fn scene_growth_needs_refusals_and_two_kinds_of_headroom() {
        let max = TARGET + MAX_RESERVE;
        assert_eq!(next(TARGET, max, 0, STEP, 7 << 30), TARGET);
        assert_eq!(next(TARGET, max, 100, STEP, 5 << 30), TARGET);
        assert_eq!(next(TARGET, max, 100, STEP, 7 << 30), TARGET + STEP);
        assert_eq!(next(max, max, 100, STEP, 7 << 30), max);
        assert_eq!(next(max, max, 100, STEP - 1, 7 << 30), max - STEP);
        assert_eq!(next(max, max, 100, STEP, 3 << 30), max - STEP);
        assert_eq!(next(TARGET, max, 100, 0, 0), TARGET);
    }
    #[test]
    fn heap_credit_and_return_are_bounded() {
        assert_eq!(card_room(10, 11, 8 * STEP), 0);
        assert_eq!(card_room(10, 9, 8 * STEP), STEP + 1);
        assert_eq!(card_room(10, 9, STEP), 1);
        assert!(!admit(TARGET, TARGET + STEP, TARGET + 1));
        assert!(!admit(TARGET, TARGET + STEP, TARGET - 1));
        assert!(admit(TARGET, TARGET + STEP, TARGET - STEP));
        assert!(admit(TARGET + STEP, TARGET, TARGET));
    }
    #[test]
    fn short_bursts_do_not_wait_and_progress_resets_the_count() {
        let mut state = (0, 0);
        for i in 1..=3 * BURST {
            state = streak(state, 1, false);
            assert_eq!(state.1 == BURST, i % BURST == 0);
        }
        assert_eq!(streak(state, 2, false), (2, 1));
        assert_eq!(streak(state, 1, true), (1, 0));
    }
}
