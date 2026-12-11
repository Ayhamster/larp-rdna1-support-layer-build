//! The title's clocks: each one it imports (performance counter and frequency, the C++
//! runtime's, tick count, system and local time) is called through a shim here that knows its
//! caller. The shims are installed only with one of two switches; without either the title
//! binds the host's clocks as before.
//!
//! `LARP_FIXED_CLOCK=<ms>` (off by default): a virtual clock, so that a replay reaches the same
//! game state at every main-loop iteration whatever the frames really take. The title advances
//! its simulation by the performance counter's elapsed time; here that time advances by `<ms>`
//! a main-loop iteration (33.333 for 30 a second) and by nothing else.
//!
//! - The boundary is the application object's frame-timer tick (vtable slot 2, title+0x94def0):
//!   its counter read, which returns to [`TICK_RETURN`], happens once a main-loop iteration and
//!   on the main thread alone. The thread that first makes it is taken as the main thread, and
//!   virtual time starts there at the real counter (`V0`), so there is no jump.
//! - At iteration `n` the boundary value is `V = V0 + n * step` (`step`: `<ms>` in counter
//!   ticks). The main thread's reads give `V + k`, `k` its reads since the boundary: the same
//!   every run, since it reads from fixed places in a fixed order. `k` stops at `step - 1`.
//! - Any other thread gets `V` plus the real time since the boundary, bent so that it never
//!   reaches `V + step - 1` ([`other_offset`]: linear for the first half step, then slowing
//!   towards the end, so a worker timing a timeout still sees time move however long a frame
//!   really takes); never less than it was given before (a per-thread clamp, which also covers a
//!   read that straddles a boundary).
//! - Before the first boundary (start-up, loading) the real counter passes through.
//! - The frequency is the host's. `_Query_perf_counter` is the counter (msvcp140 reads
//!   `QueryPerformanceCounter`), `GetTickCount64` its milliseconds.
//! - Date clocks (`GetSystemTime[Precise]AsFileTime`, `GetSystemTime`, `GetLocalTime`,
//!   `_Xtime_get_ticks`, `_time64`) read [`EPOCH`] (2026-01-01 12:00:00 UTC; local time is UTC)
//!   plus the virtual time since the first boundary. Before it they read one hour before the
//!   epoch plus the real time since the shims were made, held below the epoch: monotonic across
//!   the start, and the date the same at every iteration of every run.
//! - At each boundary the input script's frame-locked steps are applied on the main thread
//!   (`super::gameinput::main_loop`), and `cf<N>` counts main-loop iterations ([`loops`]).
//!
//! `LARP_CLOCK_TRACE=1` (off by default): which of the title's code reads which clock, on which
//! thread, and how often a frame. From the control anchor on for [`COUNTED`] frames the reads
//! are counted by clock, place and thread; in [`SEQUENCE`] frames every read is kept in order,
//! with its frame and its counter value (the host's). Then the trace is written once to
//! `LARP_CLOCK_TRACE_OUT` (`clock-trace.txt`) and the shims stop noting.

#![allow(non_snake_case)] // the shims carry the names the title imports

use std::cell::Cell;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering, fence};
use std::sync::{Mutex, Once, OnceLock};
use std::time::{Duration, Instant};

use crate::modules::files::host;
use crate::{HleModule, hle_export};

/// The shims, with either switch.
pub(crate) fn installed() -> bool {
    on() || fixed()
}

// ---- the fixed clock ----

/// Title RVA the frame-timer tick's counter read returns to: the main loop's boundary.
const TICK_RETURN: usize = 0x94_df0b;

/// 2026-01-01 12:00:00 UTC as a `FILETIME` (100 ns since 1601): the date at the first boundary.
pub const EPOCH: u64 = (1_767_225_600 + 12 * 3600 + UNIX_1601_S) * 10_000_000;
/// Seconds from 1601 to 1970.
const UNIX_1601_S: u64 = 11_644_473_600;
/// What the date clocks read before the first boundary: this much before [`EPOCH`], plus the
/// real time since the shims were made.
const LEAD: u64 = 3600 * 10_000_000;

/// `LARP_FIXED_CLOCK`: milliseconds a main-loop iteration, from 0.1 to 1000.
fn parse_ms(value: &str) -> Option<f64> {
    value.trim().parse::<f64>().ok().filter(|ms| ms.is_finite() && (0.1..=1000.0).contains(ms))
}

/// `LARP_FIXED_CLOCK`'s milliseconds a main-loop iteration, when set (a bad value warns, off).
fn fixed_ms() -> Option<f64> {
    static MS: OnceLock<Option<f64>> = OnceLock::new();
    *MS.get_or_init(|| {
        let value = std::env::var("LARP_FIXED_CLOCK").ok().filter(|v| !v.trim().is_empty())?;
        let ms = parse_ms(&value);
        if ms.is_none() {
            tracing::warn!(value, "LARP_FIXED_CLOCK: not milliseconds from 0.1 to 1000; the clock is the host's");
        }
        ms
    })
}

/// Whether the fixed clock is on (`LARP_FIXED_CLOCK`).
pub fn fixed() -> bool {
    fixed_ms().is_some()
}

/// Counter ticks in `ms` at `freq` ticks a second; at least 2, so the main thread has room.
fn step_ticks(ms: f64, freq: i64) -> i64 {
    ((ms * freq as f64 / 1000.0).round() as i64).max(2)
}

/// Where another thread's read lands after the boundary, `d` real ticks after it: `d` for the
/// first half step, then slower and slower, always short of `step - 1`.
fn other_offset(d: i64, step: i64) -> i64 {
    let d = d.max(0);
    let top = step - 1;
    let half = top / 2;
    if d <= half {
        return d;
    }
    // half + a·e/(e + a): slope 1 where it joins, and below half + a = top for every e.
    let (a, e) = (i128::from(top - half), i128::from(d - half));
    half + (a * e / (e + a)) as i64
}

/// The main thread's `k`th read since the boundary: `k`, at most `step - 1`.
fn main_offset(k: i64, step: i64) -> i64 {
    k.min(step - 1)
}

/// `ticks` of the counter in 100 ns units.
fn hundred_ns(ticks: i64, freq: i64) -> i64 {
    (i128::from(ticks) * 10_000_000 / i128::from(freq.max(1))) as i64
}

/// The date at virtual counter `value`: after the start (`v0`), [`EPOCH`] plus the time since
/// `v0`; before it, [`LEAD`] before the epoch plus the time since `origin`, held below it.
fn file_time(value: i64, v0: Option<i64>, origin: i64, freq: i64) -> u64 {
    match v0 {
        Some(v0) => EPOCH.saturating_add_signed(hundred_ns(value - v0, freq)),
        None => (EPOCH - LEAD).saturating_add_signed(hundred_ns(value - origin, freq)).min(EPOCH - 1),
    }
}

/// A `FILETIME` as `SYSTEMTIME`: year, month, day of week (0 Sunday), day, hour, minute,
/// second, millisecond.
fn system_time(ft: u64) -> [u16; 8] {
    let ms_all = ft / 10_000;
    let days = ms_all / 86_400_000;
    let ms_day = ms_all % 86_400_000;
    // Days since 1970, then the civil date (H. Hinnant's days_from_civil, inverted).
    let z = days as i64 - 134_774 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    [
        year as u16,
        month as u16,
        // 1601-01-01 was a Monday.
        ((days + 1) % 7) as u16,
        day as u16,
        (ms_day / 3_600_000) as u16,
        (ms_day / 60_000 % 60) as u16,
        (ms_day / 1000 % 60) as u16,
        (ms_day % 1000) as u16,
    ]
}

fn host_qpc() -> i64 {
    let mut v = 0i64;
    host!("kernel32.dll", "QueryPerformanceCounter": extern "system" fn(*mut i64) -> i32)(&mut v);
    v
}

/// The host's counter frequency.
fn freq() -> i64 {
    static FREQ: OnceLock<i64> = OnceLock::new();
    *FREQ.get_or_init(|| {
        let mut v = 0i64;
        host!("kernel32.dll", "QueryPerformanceFrequency": extern "system" fn(*mut i64) -> i32)(&mut v);
        v.max(1)
    })
}

/// The real counter when the shims were made: the date clocks' start before the first boundary.
fn origin() -> i64 {
    static ORIGIN: OnceLock<i64> = OnceLock::new();
    *ORIGIN.get_or_init(host_qpc)
}

/// The main thread, once the first boundary is seen; 0 before.
static MAIN: AtomicU32 = AtomicU32::new(0);
static START: Once = Once::new();
/// Ticks a main-loop iteration; `V0`.
static STEP: AtomicI64 = AtomicI64::new(0);
static V0: AtomicI64 = AtomicI64::new(0);
/// The boundaries so far (`n`); the boundary value `V`; the real counter at the boundary. Written
/// by the main thread alone, under [`SEQ`] (odd while they change).
static N: AtomicU64 = AtomicU64::new(0);
static V: AtomicI64 = AtomicI64::new(0);
static REAL: AtomicI64 = AtomicI64::new(0);
static SEQ: AtomicU64 = AtomicU64::new(0);
/// The main thread's reads since the boundary.
static K: AtomicI64 = AtomicI64::new(0);
/// Reads another thread made past the linear half step; main-thread reads held at `step - 1`.
static BENT: AtomicU64 = AtomicU64::new(0);
static HELD: AtomicU64 = AtomicU64::new(0);
/// The title RVA [`TICK_RETURN`] as an address, once the title is mapped.
static TICK_SITE: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    /// The last value this thread was given.
    static LAST: Cell<i64> = const { Cell::new(i64::MIN) };
}

/// The main-loop iterations since the fixed clock started (0 before, and without it).
pub fn loops() -> u64 {
    N.load(Ordering::Acquire)
}

/// Whether the fixed clock has seen its first boundary.
pub fn started() -> bool {
    MAIN.load(Ordering::Acquire) != 0
}

/// Main-loop iterations a hold of `held` lasts under the fixed clock: the first boundary at which
/// the virtual time since it began is at least `held`; at least 1.
pub(crate) fn loops_for(held: Duration) -> u64 {
    let ms = fixed_ms().unwrap_or(1000.0 / 30.0);
    hold_loops(held, ms)
}

fn hold_loops(held: Duration, ms: f64) -> u64 {
    // A hair under, so 150 ms at 50 ms an iteration is 3 and not 4 by rounding.
    ((held.as_secs_f64() * 1000.0 / ms - 1e-9).ceil() as u64).max(1)
}

/// Time since the shims were made, for larp's own gates (apps/larp's control gate): real without
/// the fixed clock; with it, real until the first boundary and then that plus the virtual time
/// in whole main-loop iterations, so the same at every iteration whichever thread asks. Never
/// less than it gave before.
pub fn elapsed() -> Duration {
    static REAL_START: OnceLock<Instant> = OnceLock::new();
    if !fixed() {
        return REAL_START.get_or_init(Instant::now).elapsed();
    }
    static MAX: AtomicI64 = AtomicI64::new(0);
    let ticks = if started() {
        V0.load(Ordering::Relaxed) + loops() as i64 * STEP.load(Ordering::Relaxed) - origin()
    } else {
        host_qpc() - origin()
    };
    let ticks = MAX.fetch_max(ticks, Ordering::Relaxed).max(ticks);
    Duration::from_nanos((hundred_ns(ticks.max(0), freq()) as u64).saturating_mul(100))
}

fn thread_id() -> u32 {
    // SAFETY: no arguments.
    unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }
}

/// `v`, or the last value this thread was given if that is more.
fn monotonic(v: i64) -> i64 {
    LAST.try_with(|last| {
        let v = v.max(last.get());
        last.set(v);
        v
    })
    .unwrap_or(v)
}

fn tick_site() -> usize {
    match TICK_SITE.load(Ordering::Relaxed) {
        0 => match crate::runtime::main_image() {
            Some(base) => {
                TICK_SITE.store(base + TICK_RETURN, Ordering::Relaxed);
                base + TICK_RETURN
            }
            None => usize::MAX,
        },
        site => site,
    }
}

/// The fixed clock's counter, read by the title's code at `caller`.
fn read(caller: usize) -> i64 {
    let main = MAIN.load(Ordering::Acquire);
    if main == 0 {
        if caller == tick_site() {
            let tid = thread_id();
            START.call_once(|| start(tid));
            if MAIN.load(Ordering::Acquire) == tid {
                return V.load(Ordering::Relaxed);
            }
            return read(0);
        }
        return monotonic(host_qpc());
    }
    let step = STEP.load(Ordering::Relaxed);
    if thread_id() == main {
        if caller == tick_site() {
            return boundary(step);
        }
        let k = K.fetch_add(1, Ordering::Relaxed) + 1;
        if k == step - 1 {
            HELD.fetch_add(1, Ordering::Relaxed);
            tracing::warn!(reads = k, "fixed clock: the main thread read the counter a whole step's ticks in one iteration; held there");
        }
        return V.load(Ordering::Relaxed) + main_offset(k, step);
    }
    let (v, real) = loop {
        let s = SEQ.load(Ordering::Acquire);
        if s & 1 != 0 {
            std::hint::spin_loop();
            continue;
        }
        let (v, real) = (V.load(Ordering::Relaxed), REAL.load(Ordering::Relaxed));
        fence(Ordering::Acquire);
        if SEQ.load(Ordering::Relaxed) == s {
            break (v, real);
        }
    };
    let d = host_qpc() - real;
    if d > (step - 1) / 2 {
        BENT.fetch_add(1, Ordering::Relaxed);
    }
    monotonic(v + other_offset(d, step))
}

/// The first boundary, on thread `tid`: virtual time starts at the real counter.
fn start(tid: u32) {
    let (Some(ms), freq) = (fixed_ms(), freq()) else { return };
    let step = step_ticks(ms, freq);
    let v0 = monotonic(host_qpc());
    STEP.store(step, Ordering::Relaxed);
    V0.store(v0, Ordering::Relaxed);
    V.store(v0, Ordering::Relaxed);
    REAL.store(v0, Ordering::Relaxed);
    MAIN.store(tid, Ordering::Release);
    tracing::info!(
        thread = tid,
        v0,
        step,
        ms,
        freq,
        "fixed clock: started at the main loop's first frame-timer tick; {ms} ms an iteration from here"
    );
    crate::modules::gameinput::main_loop(0);
}

/// A boundary on the main thread: the next iteration's value.
fn boundary(step: i64) -> i64 {
    let n = N.load(Ordering::Relaxed) + 1;
    let v = V0.load(Ordering::Relaxed) + n as i64 * step;
    let real = host_qpc();
    let s = SEQ.load(Ordering::Relaxed);
    SEQ.store(s + 1, Ordering::Relaxed);
    fence(Ordering::Release);
    V.store(v, Ordering::Relaxed);
    REAL.store(real, Ordering::Relaxed);
    N.store(n, Ordering::Release);
    SEQ.store(s + 2, Ordering::Release);
    K.store(0, Ordering::Relaxed);
    if n % 1000 == 0 {
        tracing::debug!(
            loops = n,
            bent = BENT.load(Ordering::Relaxed),
            held = HELD.load(Ordering::Relaxed),
            "fixed clock: other-thread reads past half a step, main-thread reads held at a step"
        );
    }
    crate::modules::gameinput::main_loop(n);
    v
}

/// The date at a read by `caller`, under the fixed clock.
fn date(caller: usize) -> u64 {
    let value = read(caller);
    let v0 = started().then(|| V0.load(Ordering::Relaxed));
    file_time(value, v0, origin(), freq())
}

/// 100 ns units since 1970 at a read by `caller`, under the fixed clock.
fn since_1970(caller: usize) -> i64 {
    (date(caller) - UNIX_1601_S * 10_000_000) as i64
}

// ---- the trace ----

/// Frames after the anchor whose reads are counted, then written.
const COUNTED: u64 = 300;
/// Frames after the anchor whose every read is kept in order.
const SEQUENCE: std::ops::Range<u64> = 150..153;

const CLOCKS: [&str; 11] = [
    "QueryPerformanceCounter",
    "QueryPerformanceFrequency",
    "_Query_perf_counter",
    "_Query_perf_frequency",
    "_Xtime_get_ticks",
    "GetTickCount64",
    "GetSystemTimeAsFileTime",
    "GetSystemTimePreciseAsFileTime",
    "GetSystemTime",
    "GetLocalTime",
    "_time64",
];

/// 0 before the anchor, 1 tracing, 2 written.
static STATE: AtomicU8 = AtomicU8::new(0);
static WRITING: AtomicBool = AtomicBool::new(false);

#[derive(Default)]
struct Trace {
    /// Reads by clock, caller and thread; with the frame-start thread's marked.
    counts: HashMap<(u8, usize, u32), u64>,
    /// In the sequence frames: frame since the anchor, thread, clock, caller, counter value.
    sequence: Vec<(u64, u32, u8, usize, i64)>,
    names: HashMap<u32, String>,
}

fn trace() -> &'static Mutex<Trace> {
    static TRACE: OnceLock<Mutex<Trace>> = OnceLock::new();
    TRACE.get_or_init(Default::default)
}

/// Whether the trace is on (`LARP_CLOCK_TRACE=1`).
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_CLOCK_TRACE").is_ok_and(|v| v.trim() == "1"))
}

/// A read of clock `clock` by the title's code at `caller`.
fn note(clock: u8, caller: usize) {
    match STATE.load(Ordering::Relaxed) {
        2 => return,
        0 => {
            if crate::modules::gameinput::anchor_frames().is_none() {
                return;
            }
            STATE.store(1, Ordering::Relaxed);
        }
        _ => {}
    }
    let Some(frame) = crate::modules::gameinput::anchor_frames() else { return };
    if frame >= COUNTED {
        if !WRITING.swap(true, Ordering::AcqRel) {
            STATE.store(2, Ordering::Relaxed);
            write();
        }
        return;
    }
    let tid = thread_id();
    let mut t = trace().lock().unwrap_or_else(|e| e.into_inner());
    *t.counts.entry((clock, caller, tid)).or_default() += 1;
    if SEQUENCE.contains(&frame) {
        let value = host_qpc();
        t.sequence.push((frame, tid, clock, caller, value));
    }
    if !t.names.contains_key(&tid) {
        let name = std::thread::current().name().unwrap_or("").to_owned();
        t.names.insert(tid, name);
    }
}

fn place(caller: usize) -> String {
    match crate::runtime::main_image().and_then(|base| caller.checked_sub(base)) {
        Some(rva) if rva < 0x0c00_0000 => format!("title+{rva:#x}"),
        _ => larp_loader::locate(caller),
    }
}

fn write() {
    let t = trace().lock().unwrap_or_else(|e| e.into_inner());
    let frame_thread = larp_gpu::frame::origin_thread();
    let mut out = String::new();
    let _ = writeln!(out, "# clock trace: {COUNTED} frames from the control anchor; frame-start thread {frame_thread}");
    let _ = writeln!(out, "# counts: clock, place, thread (name, * = frame-start thread), reads, reads a frame");
    let mut rows: Vec<_> = t.counts.iter().collect();
    rows.sort_by(|a, b| b.1.cmp(a.1));
    for (&(clock, caller, tid), &n) in rows {
        let name = t.names.get(&tid).map_or("", String::as_str);
        let mark = if tid == frame_thread { "*" } else { "" };
        let _ = writeln!(
            out,
            "{} {} {tid}{mark} ({name}) {n} {:.2}",
            CLOCKS[clock as usize],
            place(caller),
            n as f64 / COUNTED as f64
        );
    }
    let _ = writeln!(out, "# sequence, frames {:?}: frame, thread, clock, place, counter", SEQUENCE);
    for &(frame, tid, clock, caller, value) in &t.sequence {
        let mark = if tid == frame_thread { "*" } else { "" };
        let _ = writeln!(out, "{frame} {tid}{mark} {} {} {value}", CLOCKS[clock as usize], place(caller));
    }
    let path = std::env::var("LARP_CLOCK_TRACE_OUT").unwrap_or_else(|_| "clock-trace.txt".into());
    match std::fs::write(&path, out) {
        Ok(()) => tracing::info!(path, reads = t.counts.values().sum::<u64>(), "clock trace written"),
        Err(e) => tracing::warn!(path, error = %e, "clock trace not written"),
    }
}

// ---- the shims ----

/// A shim for a clock taking `$args`: the caller's return address as the next argument (in
/// `$reg`), then the function that reads the clock (`$caller` names the address in `$body`) and
/// notes the read for the trace.
macro_rules! shim {
    ($name:ident, $from:ident, $reg:literal, ($($a:ident: $t:ty),*) -> $r:ty, $clock:expr, |$caller:ident| $body:block) => {
        #[unsafe(naked)]
        extern "system" fn $name($(_: $t),*) -> $r {
            core::arch::naked_asm!(concat!("mov ", $reg, ", [rsp]"), "jmp {from}", from = sym $from)
        }
        extern "system" fn $from($($a: $t,)* $caller: usize) -> $r {
            let r = $body;
            if on() {
                note($clock, $caller);
            }
            r
        }
    };
}

shim!(QueryPerformanceCounter, qpc_from, "rdx", (v: *mut i64) -> i32, 0, |caller| {
    if !fixed() {
        host!("kernel32.dll", "QueryPerformanceCounter": extern "system" fn(*mut i64) -> i32)(v)
    } else if v.is_null() {
        0
    } else {
        // SAFETY: checked non-null; the title passes room for the counter.
        unsafe { v.write(read(caller)) };
        1
    }
});
shim!(QueryPerformanceFrequency, qpf_from, "rdx", (v: *mut i64) -> i32, 1, |_caller| {
    host!("kernel32.dll", "QueryPerformanceFrequency": extern "system" fn(*mut i64) -> i32)(v)
});
shim!(_Query_perf_counter, perf_counter_from, "rcx", () -> i64, 2, |caller| {
    if fixed() { read(caller) } else { host!("msvcp140.dll", "_Query_perf_counter": extern "C" fn() -> i64)() }
});
shim!(_Query_perf_frequency, perf_frequency_from, "rcx", () -> i64, 3, |_caller| {
    host!("msvcp140.dll", "_Query_perf_frequency": extern "C" fn() -> i64)()
});
shim!(_Xtime_get_ticks, xtime_from, "rcx", () -> i64, 4, |caller| {
    if fixed() { since_1970(caller) } else { host!("msvcp140.dll", "_Xtime_get_ticks": extern "C" fn() -> i64)() }
});
shim!(GetTickCount64, ticks_from, "rcx", () -> u64, 5, |caller| {
    if fixed() {
        (hundred_ns(read(caller), freq()) / 10_000) as u64
    } else {
        host!("kernel32.dll", "GetTickCount64": extern "system" fn() -> u64)()
    }
});
shim!(GetSystemTimeAsFileTime, file_time_from, "rdx", (v: *mut u64) -> (), 6, |caller| {
    if !fixed() {
        host!("kernel32.dll", "GetSystemTimeAsFileTime": extern "system" fn(*mut u64))(v)
    } else if !v.is_null() {
        // SAFETY: checked non-null; a FILETIME, 4-aligned: written unaligned.
        unsafe { v.write_unaligned(date(caller)) }
    }
});
shim!(GetSystemTimePreciseAsFileTime, precise_from, "rdx", (v: *mut u64) -> (), 7, |caller| {
    if !fixed() {
        host!("kernel32.dll", "GetSystemTimePreciseAsFileTime": extern "system" fn(*mut u64))(v)
    } else if !v.is_null() {
        // SAFETY: as above.
        unsafe { v.write_unaligned(date(caller)) }
    }
});
shim!(GetSystemTime, system_time_from, "rdx", (v: *mut u16) -> (), 8, |caller| {
    if !fixed() {
        host!("kernel32.dll", "GetSystemTime": extern "system" fn(*mut u16))(v)
    } else if !v.is_null() {
        // SAFETY: checked non-null; a SYSTEMTIME is eight u16s.
        unsafe { v.cast::<[u16; 8]>().write_unaligned(system_time(date(caller))) }
    }
});
shim!(GetLocalTime, local_time_from, "rdx", (v: *mut u16) -> (), 9, |caller| {
    if !fixed() {
        host!("kernel32.dll", "GetLocalTime": extern "system" fn(*mut u16))(v)
    } else if !v.is_null() {
        // SAFETY: as above; local time is UTC under the fixed clock.
        unsafe { v.cast::<[u16; 8]>().write_unaligned(system_time(date(caller))) }
    }
});
shim!(_time64, time64_from, "rdx", (v: *mut i64) -> i64, 10, |caller| {
    if !fixed() {
        host!("ucrtbase.dll", "_time64": extern "C" fn(*mut i64) -> i64)(v)
    } else {
        let t = since_1970(caller) / 10_000_000;
        if !v.is_null() {
            // SAFETY: checked non-null; the title passes room for a time_t.
            unsafe { v.write_unaligned(t) };
        }
        t
    }
});

/// The clock shims, with `LARP_FIXED_CLOCK` or `LARP_CLOCK_TRACE=1` only; first in the registry,
/// so they stand in front of any other module's export of the same name (none has one).
pub(crate) fn module() -> HleModule {
    if fixed() {
        // The date clocks' start before the first boundary, and the frequency, up front.
        let _ = (origin(), freq());
    }
    HleModule {
        name: "clock",
        dlls: &[
            "kernel32.dll",
            "kernelbase.dll",
            "api-ms-win-core-profile-*",
            "api-ms-win-core-sysinfo-*",
            "msvcp140.dll",
            "ucrtbase.dll",
            "api-ms-win-crt-time-*",
        ],
        exports: vec![
            hle_export!(QueryPerformanceCounter),
            hle_export!(QueryPerformanceFrequency),
            hle_export!(_Query_perf_counter),
            hle_export!(_Query_perf_frequency),
            hle_export!(_Xtime_get_ticks),
            hle_export!(GetTickCount64),
            hle_export!(GetSystemTimeAsFileTime),
            hle_export!(GetSystemTimePreciseAsFileTime),
            hle_export!(GetSystemTime),
            hle_export!(GetLocalTime),
            hle_export!(_time64),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_reads_milliseconds() {
        assert_eq!(parse_ms("33.333"), Some(33.333));
        assert_eq!(parse_ms(" 16.5 "), Some(16.5));
        assert_eq!(parse_ms("0"), None);
        assert_eq!(parse_ms("-5"), None);
        assert_eq!(parse_ms("nan"), None);
        assert_eq!(parse_ms("inf"), None);
        assert_eq!(parse_ms("5000"), None);
        assert_eq!(parse_ms("fast"), None);
    }

    #[test]
    fn a_step_is_the_milliseconds_in_ticks() {
        assert_eq!(step_ticks(33.333, 10_000_000), 333_330);
        assert_eq!(step_ticks(1000.0 / 60.0, 10_000_000), 166_667);
        assert_eq!(step_ticks(0.1, 1), 2, "at least 2");
    }

    #[test]
    fn other_threads_stay_short_of_the_next_boundary() {
        let step = 333_330;
        let half = (step - 1) / 2;
        assert_eq!(other_offset(-50, step), 0);
        assert_eq!(other_offset(0, step), 0);
        assert_eq!(other_offset(1234, step), 1234);
        assert_eq!(other_offset(half, step), half);
        let mut last = 0;
        for d in (0..step * 1000).step_by(997).chain([i64::MAX / 4]) {
            let o = other_offset(d, step);
            assert!(o >= last, "monotonic in d");
            assert!(o < step - 1, "short of V + step - 1 at {d}");
            last = o;
        }
        // Still moving well past the step: a timeout is not frozen.
        assert!(other_offset(step * 10, step) > other_offset(step * 5, step));
        // A tiny step.
        for d in 0..100 {
            assert!(other_offset(d, 2) < 1);
            assert!(other_offset(d, 3) < 2);
        }
    }

    #[test]
    fn main_reads_stop_before_the_next_boundary() {
        assert_eq!(main_offset(0, 100), 0);
        assert_eq!(main_offset(33, 100), 33);
        assert_eq!(main_offset(500, 100), 99);
    }

    #[test]
    fn a_thread_is_never_given_less() {
        std::thread::spawn(|| {
            assert_eq!(monotonic(10), 10);
            assert_eq!(monotonic(7), 10);
            assert_eq!(monotonic(12), 12);
        })
        .join()
        .unwrap();
        // Per thread: another starts afresh.
        std::thread::spawn(|| assert_eq!(monotonic(3), 3)).join().unwrap();
    }

    #[test]
    fn holds_count_iterations() {
        let ms = 100.0 / 3.0;
        assert_eq!(hold_loops(Duration::from_millis(150), ms), 5);
        assert_eq!(hold_loops(Duration::from_millis(150), 50.0), 3);
        assert_eq!(hold_loops(Duration::from_millis(1), ms), 1);
        assert_eq!(hold_loops(Duration::ZERO, ms), 1);
        assert_eq!(hold_loops(Duration::from_millis(3000), ms), 90);
    }

    #[test]
    fn the_epoch_is_new_year_2026_at_noon() {
        assert_eq!(system_time(EPOCH), [2026, 1, 4, 1, 12, 0, 0, 0]);
        assert_eq!(system_time(UNIX_1601_S * 10_000_000), [1970, 1, 4, 1, 0, 0, 0, 0]);
        // 2028-02-29 23:59:59.999 (a Tuesday).
        let leap = (1_835_481_599 + UNIX_1601_S) * 10_000_000 + 9_990_000;
        assert_eq!(system_time(leap), [2028, 2, 2, 29, 23, 59, 59, 999]);
    }

    #[test]
    fn the_date_runs_on_across_the_start() {
        let freq = 10_000_000;
        let origin = 1_000;
        // Before: an hour before the epoch plus the real time, held below it.
        assert_eq!(file_time(origin, None, origin, freq), EPOCH - LEAD);
        assert_eq!(file_time(origin + 5 * freq, None, origin, freq), EPOCH - LEAD + 50_000_000);
        assert_eq!(file_time(origin + 7200 * freq, None, origin, freq), EPOCH - 1);
        // After: the epoch at V0, then the virtual time.
        let v0 = origin + 30 * freq;
        assert_eq!(file_time(v0, Some(v0), origin, freq), EPOCH);
        assert_eq!(file_time(v0 + 333_330, Some(v0), origin, freq), EPOCH + 333_330);
        let before = file_time(v0 - 1, None, origin, freq);
        assert!(before < file_time(v0, Some(v0), origin, freq));
        // Another frequency keeps the units.
        assert_eq!(file_time(v0 + 3_000_000, Some(v0), origin, 3_000_000), EPOCH + 10_000_000);
    }
}
