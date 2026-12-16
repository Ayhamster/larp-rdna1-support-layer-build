//! Isolated pager fixtures adapted from skuza-oss/vodka bd9b7c28 (GPL-3.0).
use super::*;

fn with_map_pool(mut budget: u64, pages: u32, test: impl FnOnce(&Locked, &mut State)) {
    use windows_sys::Win32::System::Memory::{
        MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree,
    };

    struct Arena(*mut std::ffi::c_void);
    impl Drop for Arena {
        fn drop(&mut self) {
            // SAFETY: the reservation made below, no longer in use.
            assert_ne!(unsafe { VirtualFree(self.0, 0, MEM_RELEASE) }, 0);
        }
    }
    // SAFETY: reserves a private arena; State commits only its pages.
    let arena = Arena(unsafe {
        VirtualAlloc(
            std::ptr::null(),
            pages as usize * PAGE,
            MEM_RESERVE,
            PAGE_READWRITE,
        )
    });
    assert!(!arena.0.is_null());
    let (mut used, mut peak, mut starved) = (0u64, 0u64, 0u8);
    extern "system" fn unlock(_: usize) {}
    let title = Title {
        lock: 0,
        lock_fn: 0,
        unlock_fn: unlock as *const () as usize,
        used: (&raw mut used) as usize,
        budget: (&raw mut budget) as usize,
        starved: (&raw mut starved) as usize,
        peak: (&raw mut peak) as usize,
        categories: 0,
    };
    // This isolated pool has no concurrent users and needs no title lock.
    let t = Locked(&title);
    let mut st = State::new(arena.0 as usize, pages);
    test(&t, &mut st);
    assert!(t.used() <= t.budget());
    assert_eq!(t.used(), st.counted);
    COMMITTED.fetch_sub(st.counted, Relaxed);
}

fn resource_map(virtuals: u8, sizes: &[u64]) -> Vec<u64> {
    let mut map = vec![0; 2 + 3 * sizes.len()];
    map[0] = u64::from(virtuals) | ((sizes.len() as u64 - u64::from(virtuals)) << 8);
    for (i, &size) in sizes.iter().enumerate() {
        map[4 + 3 * i] = size;
    }
    map
}

unsafe fn alloc_map_locked(t: &Locked, st: &mut State, map: *mut u8) -> bool {
    let shared = Mutex::new(Some(std::mem::replace(st, State::new(0, 0))));
    // SAFETY: isolated arena, no live title and a caller-owned complete map.
    let result = unsafe { alloc_map_impl(t, map, true, || shared.lock().unwrap()) };
    *st = shared.into_inner().unwrap().unwrap();
    result
}

#[test]
fn map_reuses_both_small_page_classes_at_the_budget() {
    with_map_pool(2 * PAGE as u64, 4, |t, st| {
        let cpu = st.slots(t, 1, false).unwrap();
        let gpu = st.slots(t, 1, true).unwrap();
        assert_eq!(t.used(), t.budget());
        let mut map = resource_map(1, &[SLOT as u64, SLOT as u64]);
        // SAFETY: a live map with two chunks and an isolated pool.
        assert!(unsafe { alloc_map_locked(t, st, map.as_mut_ptr().cast()) });
        assert_eq!(map[3] as usize, cpu + SLOT);
        assert_eq!(map[6] as usize, gpu + SLOT);
        assert_eq!(t.used(), 2 * PAGE as u64);
    });
}

#[test]
fn map_reserves_blocks_before_charging_small_pages() {
    with_map_pool(2 * PAGE as u64, 4, |t, st| {
        // One block and separate CPU/GPU small pages need three pages.
        let mut map = resource_map(2, &[PAGE as u64, SLOT as u64, SLOT as u64]);
        // SAFETY: a live map with three chunks and an isolated pool.
        assert!(!unsafe { alloc_map_locked(t, st, map.as_mut_ptr().cast()) });
        assert_eq!(t.used(), 0);
        assert!(st.blocks.is_empty());
        assert!(st.small.is_empty());
    });
    with_map_pool(3 * PAGE as u64, 4, |t, st| {
        let mut map = resource_map(2, &[PAGE as u64, SLOT as u64, SLOT as u64]);
        // SAFETY: the same map fits when all three pages can be charged.
        assert!(unsafe { alloc_map_locked(t, st, map.as_mut_ptr().cast()) });
        assert_eq!(t.used(), 3 * PAGE as u64);
        assert_eq!(st.blocks.len(), 1);
        assert_eq!(st.small.len(), 2);
    });
}

#[test]
fn map_signals_pressure_when_separate_small_pages_exhaust_the_budget() {
    with_map_pool(PAGE as u64, 4, |t, st| {
        let mut map = resource_map(1, &[SLOT as u64, SLOT as u64]);
        // SAFETY: a live map with two chunks and an isolated pool.
        assert!(!unsafe { alloc_map_locked(t, st, map.as_mut_ptr().cast()) });
        assert_eq!(t.used(), 0);
        assert!(st.small.is_empty());
        // SAFETY: the fixture's live pressure byte.
        assert_eq!(unsafe { (t.0.starved as *const u8).read() }, 1);
    });
}

#[test]
fn map_does_not_treat_fragmented_slots_as_a_free_page() {
    with_map_pool(PAGE as u64, 4, |t, st| {
        let live = st.slots(t, 15, false).unwrap();
        let mut map = resource_map(1, &[2 * SLOT as u64]);
        // SAFETY: a live map with one chunk and an isolated pool.
        assert!(!unsafe { alloc_map_locked(t, st, map.as_mut_ptr().cast()) });
        assert_eq!(t.used(), PAGE as u64);
        assert_eq!(st.small[&st.page_of(live).unwrap()].used, 0x7fff);
    });
}

#[test]
fn map_rollback_preserves_slots_owned_by_an_earlier_map() {
    with_map_pool(PAGE as u64, 4, |t, st| {
        let live = st.slots(t, 1, false).unwrap();
        let mut map = resource_map(1, &[SLOT as u64, SLOT as u64]);
        // SAFETY: CPU slots fit, but the GPU chunk needs another page.
        assert!(!unsafe { alloc_map_locked(t, st, map.as_mut_ptr().cast()) });
        assert_eq!(t.used(), PAGE as u64);
        assert_eq!(st.small.len(), 1);
        assert_eq!(st.small[&st.page_of(live).unwrap()].used, 1);
    });
}

#[test]
fn map_returns_reserved_block_budget_after_arena_exhaustion() {
    with_map_pool(4 * PAGE as u64, 2, |t, st| {
        let mut map = resource_map(1, &[PAGE as u64; 3]);
        // SAFETY: a live map with three chunks and an isolated pool.
        assert!(!unsafe { alloc_map_locked(t, st, map.as_mut_ptr().cast()) });
        assert_eq!(t.used(), 0);
        assert!(st.blocks.is_empty());
    });
}

fn assert_overflowing_map_refused_before_allocation(sizes: &[u64]) {
    with_map_pool(u64::MAX, 4, |t, st| {
        let mut map = resource_map(1, sizes);
        let before = map.clone();
        // SAFETY: a live map and isolated pool; rejected sizes must not
        // reach the arena allocator, even with an unrestricted budget.
        assert!(!unsafe { alloc_map_locked(t, st, map.as_mut_ptr().cast()) });
        assert_eq!(t.used(), 0);
        assert!(st.blocks.is_empty());
        assert!(st.small.is_empty());
        // SAFETY: the fixture's live pressure byte.
        assert_eq!(unsafe { (t.0.starved as *const u8).read() }, 1);
        assert_eq!(
            map, before,
            "even an earlier valid chunk must stay untouched"
        );
    });
}

#[test]
fn map_refuses_chunk_rounding_overflow_before_allocating() {
    for size in [u64::MAX, u64::MAX - 4095, u64::MAX - 0xFFFE] {
        assert_overflowing_map_refused_before_allocation(&[PAGE as u64, size]);
    }
}

#[test]
fn map_refuses_block_reservation_sum_overflow_before_allocating() {
    // Each chunk can be rounded individually, but their sum cannot.
    assert_overflowing_map_refused_before_allocation(&[1 << 63, 1 << 63]);
    assert_overflowing_map_refused_before_allocation(&[PAGE as u64, u64::MAX - 0xFFFF]);
}

#[test]
fn map_accepts_largest_roundable_size_before_checking_arena_capacity() {
    with_map_pool(u64::MAX, 2, |t, st| {
        let mut map = resource_map(1, &[u64::MAX - 0xFFFF]);
        let before = map.clone();
        // SAFETY: the size can be rounded and reserved without overflow;
        // the isolated two-page arena must refuse it for lack of room.
        assert!(!unsafe { alloc_map_locked(t, st, map.as_mut_ptr().cast()) });
        assert_eq!(t.used(), 0);
        assert!(st.blocks.is_empty());
        // SAFETY: the fixture's live pressure byte. This is an arena
        // capacity refusal, not an invalid budget estimate.
        assert_eq!(unsafe { (t.0.starved as *const u8).read() }, 0);
        assert_eq!(map, before);
    });
}

#[test]
fn mixed_slot_churn_at_capacity_reuses_live_pages_without_growth() {
    // Compare admission, not synthetic FPS. Both pages have a permanent
    // 4 KiB owner and the budget cannot buy a third page.
    for balanced in [false, true] {
        with_map_pool(2 * PAGE as u64, 4, |t, st| {
            let permanent = [
                st.slots(t, 1, false).unwrap(),
                st.slots(t, 1, true).unwrap(),
            ];
            let mut accepted = 0;
            for i in 0..1024 {
                let cpu = (i % 15 + 1) as u32;
                let gpu = (15 - i % 15) as u32;
                let mut map = resource_map(
                    1,
                    &[u64::from(cpu) * SLOT as u64, u64::from(gpu) * SLOT as u64],
                );
                let shared = Mutex::new(Some(std::mem::replace(st, State::new(0, 0))));
                // SAFETY: a private complete two-chunk map and a fresh lock.
                let ok = unsafe {
                    alloc_map_impl(t, map.as_mut_ptr().cast(), balanced, || {
                        shared.lock().unwrap()
                    })
                };
                *st = shared.into_inner().unwrap().unwrap();
                if ok {
                    accepted += 1;
                    assert_eq!(map[3] as usize, permanent[0] + SLOT);
                    assert_eq!(map[6] as usize, permanent[1] + SLOT);
                    st.unslot(t, map[3] as usize, cpu, "CPU test slots");
                    st.unslot(t, map[6] as usize, gpu, "GPU test slots");
                }
                assert_eq!(t.used(), 2 * PAGE as u64);
                assert_eq!(st.small.len(), 2);
                assert!(st.small.values().all(|page| page.used == 1));
            }
            assert_eq!(accepted, if balanced { 1024 } else { 0 });
        });
    }
}
