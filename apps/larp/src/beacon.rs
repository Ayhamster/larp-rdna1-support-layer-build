//! The run's state for watchers outside the process (`tools/bench`): where
//! the title is (starting, its menu or loading screens, building its render
//! phases after the start press, in play) and how far the host pipelines
//! are, from the title's own functions we hook (`hooks.rs`), not from
//! guesses about frame rates.
//!
//! `LARP_BEACON` names a file; four times a second it is replaced
//! (written beside, then renamed) by one JSON object, and every change of
//! phase is also a `state` line in the log. Without the switch nothing is
//! written and the hooks only count.
//!
//! Phases: `starting` (before the first frame posted), `front` (frames
//! posted, no in-game tick in the last half second: menus, loading screens,
//! pause), `building` (inside the render phases' creation after the start
//! press, which waits for every pipeline), `in_game` (the in-game tick ran
//! in the last half second).
//!
//! `focus` is where the title's world is centred (its streaming focus, the
//! camera's or the player's place), read from the title's own global as
//! its leaf `world_focus_position_q` decodes it: a fixed place to profile
//! from, and a way to tell two runs stood in the same spot.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

static TICKS: AtomicU64 = AtomicU64::new(0);
static LAST_TICK_US: AtomicU64 = AtomicU64::new(0);
static FRAMES: AtomicU64 = AtomicU64::new(0);
static BUILDING: AtomicBool = AtomicBool::new(false);
static SESSIONS: AtomicU64 = AtomicU64::new(0);
static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
/// The title's packed focus (16 bytes) and its scale (four f32), 0 if this build has no table.
static FOCUS: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];

/// Where the title keeps its focus in this mapping (`larp_game::hooks::Focus`).
pub fn focus_at(packed: usize, scale: usize) {
    FOCUS[1].store(scale, Relaxed);
    FOCUS[0].store(packed, Relaxed);
}

/// The focus as `world_focus_position_q` makes it: lane i is the lane's f32
/// plus the i16 in word 6 or 7 (i even or odd) times scale i.
fn focus() -> Option<[f32; 3]> {
    let (packed, scale) = (FOCUS[0].load(Relaxed), FOCUS[1].load(Relaxed));
    if packed == 0 || scale == 0 {
        return None;
    }
    // SAFETY: both are in the title's mapped image (its hook table names
    // them for this build); the update thread rewrites the packed lanes
    // as we read, which can tear a reading and nothing more.
    let (lanes, scales) = unsafe {
        (std::ptr::read_volatile(packed as *const [u32; 4]), std::ptr::read_volatile(scale as *const [f32; 4]))
    };
    let coarse = [(lanes[3] & 0xFFFF) as u16 as i16, (lanes[3] >> 16) as u16 as i16];
    let p: [f32; 3] = std::array::from_fn(|i| f32::from_bits(lanes[i]) + f32::from(coarse[i % 2]) * scales[i]);
    p.iter().all(|v| v.is_finite()).then_some(p)
}

fn now_us() -> u64 {
    START.get_or_init(Instant::now).elapsed().as_micros() as u64
}

/// The in-game tick ran (once per frame of play).
pub fn ingame_tick() {
    TICKS.fetch_add(1, Relaxed);
    LAST_TICK_US.store(now_us().max(1), Relaxed);
}

/// The render thread began a frame.
pub fn frame_posted() {
    FRAMES.fetch_add(1, Relaxed);
}

/// The render phases' creation (after the start press) began or ended.
pub fn building(on: bool) {
    if on {
        SESSIONS.fetch_add(1, Relaxed);
    }
    BUILDING.store(on, Relaxed);
}

fn phase() -> &'static str {
    let last = LAST_TICK_US.load(Relaxed);
    if BUILDING.load(Relaxed) {
        "building"
    } else if last != 0 && now_us().saturating_sub(last) < 500_000 {
        "in_game"
    } else if FRAMES.load(Relaxed) == 0 {
        "starting"
    } else {
        "front"
    }
}

/// Starts the writer thread (call once, before the title runs).
pub fn start() {
    START.get_or_init(Instant::now);
    let path = std::env::var_os("LARP_BEACON").map(std::path::PathBuf::from);
    std::thread::Builder::new()
        .name("larp beacon".into())
        .spawn(move || {
            let mut last_phase = "";
            let (mut ticks_then, mut frames_then, mut then) = (0u64, 0u64, Instant::now());
            loop {
                std::thread::sleep(Duration::from_millis(250));
                let p = phase();
                let [made, loaded, making, waiting] = larp_hle::modules::d3d12x::host_counts();
                if p != last_phase {
                    println!(
                        "state          {p} (t={:.3} s, ticks {}, frames {}, pipelines being made {}, queued {})",
                        now_us() as f64 / 1e6,
                        TICKS.load(Relaxed),
                        FRAMES.load(Relaxed),
                        making,
                        waiting
                    );
                    last_phase = p;
                }
                let Some(path) = &path else { continue };
                let (ticks, frames) = (TICKS.load(Relaxed), FRAMES.load(Relaxed));
                let dt = then.elapsed().as_secs_f64().max(1e-3);
                let focus = focus().map_or("null".to_owned(), |[x, y, z]| format!("[{x:.2},{y:.2},{z:.2}]"));
                let held = larp_hle::modules::d3d12x::holding_input();
                let json = format!(
                    "{{\"pid\":{},\"focus\":{focus},\"t\":{:.3},\"phase\":\"{p}\",\"ticks\":{ticks},\"frames\":{frames},\"tick_hz\":{:.2},\"frame_hz\":{:.2},\"sessions\":{},\"route\":{},\"pipelines\":{{\"made\":{made},\"loaded\":{loaded},\"making\":{making},\"queued\":{waiting},\"held\":{held}}}}}\n",
                    std::process::id(),
                    now_us() as f64 / 1e6,
                    (ticks - ticks_then) as f64 / dt,
                    (frames - frames_then) as f64 / dt,
                    SESSIONS.load(Relaxed),
                    crate::route::beacon_json(),
                );
                (ticks_then, frames_then, then) = (ticks, frames, Instant::now());
                let tmp = path.with_extension("tmp");
                if std::fs::write(&tmp, json).is_ok() {
                    let _ = std::fs::rename(&tmp, path);
                }
            }
        })
        .ok();
}
