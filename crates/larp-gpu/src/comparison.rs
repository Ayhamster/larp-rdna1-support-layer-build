//! Optional 60-second A/B measurement for the Windows RDNA 1 launcher.
//! Meter::frame_at counts title presents. The generator's intermediate
//! presents take a separate path and never enter these samples.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

const LENGTH_US: u64 = 60_000_000;
static PRESSED: AtomicBool = AtomicBool::new(false);
static FOCUSED: AtomicBool = AtomicBool::new(true);

// Count recorded work around a measurement. No per-draw lock or GPU
// synchronization. Haze hits include the renderer's pre-draw skip checks.
pub(crate) const LIGHT: usize = 0;
pub(crate) const PROXY: usize = 1;
pub(crate) const HAZE: usize = 2;
pub(crate) const DETILED: usize = 3;
static EVENTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

pub(crate) fn note(kind: usize, amount: u64) {
    EVENTS[kind].fetch_add(amount, Relaxed);
}

// Include cumulative pass counts in the normal log too. The file is
// useful even without a Ctrl+F3 capture or a clean process exit.
pub(crate) fn log_passes() {
    if !enabled() { return; }
    let [light, proxy, haze, detiled, _] = counts();
    let (checked, limited) = crate::ambient::exposure::counts();
    crate::ambient::log_inputs();
    if light == 0 && proxy == 0 && checked == 0 { return; }
    tracing::info!(light, proxy, haze, checked, limited, gpu_detile_mib = detiled >> 20,
        "RDNA 1 totals: lighting, fog, exposure and uploads");
}

fn counts() -> [u64; 5] {
    let [light, proxy, haze, detiled] = EVENTS.each_ref().map(|v| v.load(Relaxed));
    [light, proxy, haze, detiled, crate::pipeline::host_counts()[0]]
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Picture {
    output: (u32, u32),
    upscaler: (&'static str, u32),
    hdr: bool,
    exposure: u32,
    texture_drop: u32,
}

impl Picture {
    fn current() -> Self {
        Self {
            output: crate::host::swap_dimensions(),
            upscaler: crate::dlss::active_scale(),
            hdr: crate::hdr::hdr_active(),
            exposure: crate::planes::exposure_ev().to_bits(),
            texture_drop: crate::cardmem::texture_drop(),
        }
    }
}

fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("LARP_RDNA1_PERF").is_some())
}

/// Called by the existing F9 foreground check, at most every 50 ms.
pub(crate) fn poll(ours: bool) {
    if !enabled() { return; }
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL, VK_F3};
    static HELD: AtomicBool = AtomicBool::new(false);
    FOCUSED.store(ours, Relaxed);
    // SAFETY: only query the specific shortcut while the game has focus.
    let down = ours && unsafe {
        GetAsyncKeyState(i32::from(VK_F3.0)) < 0 && GetAsyncKeyState(i32::from(VK_CONTROL.0)) < 0
    };
    if !HELD.swap(down, Relaxed) && down {
        PRESSED.store(true, Relaxed);
    }
}

fn notice(text: String) {
    use crate::overlay::{Band, Panel, Row, Span, Tone, show_at_top};
    show_at_top(Panel {
        columns: 46,
        rows: vec![Row { band: Band::Plain, spans: vec![Span { text, column: 0, tone: Tone::Value }] }],
    }.fit(46));
}

#[derive(Default)]
pub(crate) struct Capture {
    armed: Option<Instant>,
    hide: Option<Instant>,
    sample: Option<Sample>,
}

#[derive(Default)]
struct Sample {
    intervals: Vec<u32>,
    total_us: u64,
    peak_mib: u64,
    initial: [u64; 5],
    picture: Picture,
    generation: (u32, &'static str),
}

impl Sample {
    fn push(&mut self, gap: Duration, generation: (u32, &'static str)) -> Result<bool, &'static str> {
        if generation != self.generation {
            return Err("frame generation changed");
        }
        let us = gap.as_micros().min(u128::from(u32::MAX)) as u32;
        if self.intervals.len() >= 120_000 {
            return Err("too many frames");
        }
        self.intervals.push(us);
        self.total_us += u64::from(us);
        Ok(self.total_us >= LENGTH_US)
    }

    fn summarize(&mut self) -> Option<Report> {
        let count = self.intervals.len();
        if count < 100 || self.total_us < LENGTH_US { return None; }
        self.intervals.sort_unstable();
        let slow = &self.intervals[count - count.div_ceil(100)..];
        let low_us: u64 = slow.iter().map(|&n| u64::from(n)).sum();
        let ms = |p: usize| f64::from(self.intervals[(count * p).div_ceil(100) - 1]) / 1000.0;
        let seconds = self.total_us as f64 / 1e6;
        Some(Report {
            frames: count,
            seconds,
            fps: count as f64 / seconds,
            low: 1e6 * slow.len() as f64 / low_us as f64,
            p95: ms(95),
            p99: ms(99),
            worst: ms(100),
            over_50: count - self.intervals.partition_point(|&v| v <= 50_000),
            over_100: count - self.intervals.partition_point(|&v| v <= 100_000),
            vram: self.peak_mib,
            picture: self.picture,
            counts: {
                let now = counts();
                std::array::from_fn(|i| now[i].saturating_sub(self.initial[i]))
            },
            generation: self.generation,
        })
    }
}

struct Report {
    frames: usize,
    seconds: f64,
    fps: f64,
    low: f64,
    p95: f64,
    p99: f64,
    worst: f64,
    over_50: usize,
    over_100: usize,
    vram: u64,
    counts: [u64; 5],
    picture: Picture,
    generation: (u32, &'static str),
}

impl Report {
    fn line(&self) -> String {
        let (n, name) = self.generation;
        let fg = if n > 1 { format!("{name}-{n}x") } else { "off".into() };
        let (width, height) = self.picture.output;
        let (upscaler, scale) = self.picture.upscaler;
        let scale = f32::from_bits(scale);
        let hdr = if self.picture.hdr { "HDR" } else { "SDR" };
        let ev = f32::from_bits(self.picture.exposure);
        let drop = self.picture.texture_drop;
        let [light, proxy, haze, detiled, made] = self.counts;
        let mib = detiled as f64 / 1_048_576.0;
        format!("RDNA1_RESULT v1,{},{:.3},{:.2},{:.2},{:.2},{:.2},{:.2},{},{},{},{fg},\
            {width}x{height},{upscaler},{scale:.4},{hdr},{ev:.2},{drop},{light},{proxy},{haze},{mib:.2},{made}",
            self.frames, self.seconds, self.fps, self.low, self.p95, self.p99,
            self.worst, self.over_50, self.over_100, self.vram)
    }
}

fn generation() -> (u32, &'static str) {
    let (frames, name, ..) = crate::overlay::perf::generation();
    if frames > 1 { (frames, name) } else { (0, "") }
}

impl Capture {
    pub(crate) fn frame(&mut self, now: Instant, previous: Option<Instant>) {
        if !enabled() { return; }
        if self.hide.is_some_and(|until| now >= until) {
            self.hide = None;
            crate::overlay::hide_top();
        }
        if PRESSED.swap(false, Relaxed) {
            self.armed = Some(now + Duration::from_secs(3));
            self.sample = None;
            self.hide = self.armed;
            notice("60 s frame test starts in 3 s".into());
            tracing::info!("RDNA 1 comparison requested");
            return;
        }
        if self.armed.is_none() && self.sample.is_none() { return; }
        if !FOCUSED.load(Relaxed) {
            self.finish(now, Err("focus lost"));
            return;
        }
        if let Some(start) = self.armed {
            if now >= start {
                self.armed = None;
                self.sample = Some(Sample {
                    intervals: Vec::with_capacity(4096),
                    generation: generation(),
                    picture: Picture::current(),
                    initial: counts(),
                    ..Default::default()
                });
            }
            // Exclude both the countdown and the frame that straddled it.
            return;
        }
        let (Some(sample), Some(previous)) = (&mut self.sample, previous) else { return };
        if sample.picture != Picture::current() {
            self.finish(now, Err("picture settings changed"));
            return;
        }
        let before = sample.total_us;
        let done = sample.push(now.saturating_duration_since(previous), generation());
        if before / 1_000_000 != sample.total_us / 1_000_000
            && let Some(f) = crate::cardmem::last_figures()
        {
            sample.peak_mib = sample.peak_mib.max(f.used >> 20);
        }
        match done {
            Ok(false) => {}
            Ok(true) => {
                let report = sample.summarize().ok_or("under 100 frames");
                self.finish(now, report);
            }
            Err(reason) => self.finish(now, Err(reason)),
        }
    }

    fn finish(&mut self, now: Instant, report: Result<Report, &'static str>) {
        self.armed = None;
        self.sample = None;
        self.hide = Some(now + Duration::from_secs(5));
        match report {
            Ok(r) => {
                tracing::info!("{}", r.line());
                notice(format!("Game {:.1} FPS    1% low {:.1} FPS", r.fps, r.low));
            }
            Err(reason) => {
                tracing::info!("RDNA 1 comparison cancelled ({reason})");
                notice(format!("Test cancelled ({reason})"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timed_window_counts_real_intervals_and_preserves_hitches() {
        let mut s = Sample::default();
        for _ in 0..2980 {
            assert_eq!(s.push(Duration::from_millis(20), (0, "")), Ok(false));
        }
        assert!(s.summarize().is_none());
        assert_eq!(s.push(Duration::from_millis(50), (0, "")), Ok(false));
        assert_eq!(s.push(Duration::from_millis(100), (0, "")), Ok(false));
        assert_eq!(s.push(Duration::from_millis(250), (0, "")), Ok(true));
        let mut report = s.summarize().unwrap();
        report.picture = Picture {
            output: (1920, 1080), upscaler: ("FSR", 0.5882f32.to_bits()), ..Default::default()
        };
        report.counts = [2200, 3100, 840, 1 << 25, 7];
        assert_eq!(report.frames, 2983);
        assert_eq!(report.seconds, 60.0);
        assert_eq!((report.over_50, report.over_100), (2, 1));
        assert_eq!((report.p95, report.p99, report.worst), (20.0, 20.0, 250.0));
        assert!((report.low - 30_000.0 / 940.0).abs() < 1e-9);
        assert_eq!(report.line(), "RDNA1_RESULT v1,2983,60.000,49.72,31.91,20.00,20.00,250.00,2,1,0,off,1920x1080,FSR,0.5882,SDR,0.00,0,2200,3100,840,32.00,7");
    }

    #[test]
    fn generator_changes_and_short_tests_are_rejected() {
        let mut s = Sample { generation: (2, "FSR"), ..Default::default() };
        assert!(s.push(Duration::from_secs(60), (2, "FSR")).unwrap());
        assert!(s.summarize().is_none());
        assert!(s.push(Duration::from_millis(31), (0, "")).is_err());
        assert_eq!(s.intervals.len(), 1);
    }
}
