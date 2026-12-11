//! Scripted gamepad input, `LARP_INPUT_SCRIPT=<path>`: timed steps that
//! press host pad slot 0's buttons, sticks and triggers, for runs nobody
//! plays. Slot 0 is then always connected: the script's state on top of the
//! host pad there (buttons added, a stick or trigger the script sets taking
//! its value), or the script's alone with none there. The steps run in the
//! poll thread, so a reading is made per change of the merged state.
//!
//! One step a line, `#` starts a comment:
//!
//! ```text
//! <when> <what>
//! <when>: <seconds>s since the process started | f<frame> (frames begun)
//!         | c<seconds> since the control anchor ([`anchor`]: the game's
//!         control gate opening, apps/larp `route.rs`; never without a route)
//!         | cf<frames> frames begun since the control anchor: a replay
//!         locked to the game's frames, not the clock (a recording notes
//!         each line's as a `# cf<frames>` comment); under
//!         `LARP_FIXED_CLOCK` the title's main-loop iterations instead
//!         (`super::super::clock`), the step made on its main thread at
//!         the iteration's start, and a `press` or `keypress` from it held
//!         for whole iterations of virtual time
//! <what>: press <button> [<ms>]   down, held <ms> (150), up
//!         down <button> | up <button>
//!         stick <l|r> <x> <y>     -1 to 1, up positive; held until the
//!                                 next; 0 0 hands it back to the host
//!         trigger <l|r> <v>       0 to 1; 0 hands it back to the host
//!         key down <vk> <scan> <char> <dead>   a key held, as the host
//!                                 gives it (virtual key, scan code, code
//!                                 point, dead key 0/1), until `key up`
//!         key up <vk>
//!         keypress <vk> [<ms>]    a key down, held <ms> (150), up
//!         mouse <dx> <dy>         raw mouse motion (counts), as `WM_INPUT`
//!         wheel <delta>           mouse wheel (signed, after inversion)
//!         mbuttons <mask>         the mouse buttons held (larp's MB_ bits)
//!         capture <0|1>           whether the mouse is captured
//!         shot                    a picture of a frame (`LARP_CAPTURE`): the
//!                                 log names the step's frame and the picture's
//! ```
//!
//! Buttons: A, B, X, Y, MENU, VIEW, UP, DOWN, LEFT, RIGHT, LEFT_SHOULDER,
//! RIGHT_SHOULDER, LEFT_STICK, RIGHT_STICK (any case). Each step happens
//! once, at the first poll at or after its moment; steps due at the same
//! poll happen in file order. A bad line refuses the whole script.
//!
//! Pad slot 0 is connected only when the script, or the control file, has a
//! pad step (press, down, up, stick, trigger): a keyboard and mouse
//! recording ([`super::record`]) plays back with no pad, as it was played.

use std::fmt;
use std::time::{Duration, Instant};

use crate::modules::clock;

use super::{
    A, B, DOWN, KeyState, LEFT, LEFT_SHOULDER, LEFT_STICK, MENU, PadState, RIGHT, RIGHT_SHOULDER,
    RIGHT_STICK, Source, UP, VIEW, X, Y, mouse,
};

pub(super) const BUTTONS: [(&str, u32); 14] = [
    ("A", A),
    ("B", B),
    ("X", X),
    ("Y", Y),
    ("MENU", MENU),
    ("VIEW", VIEW),
    ("UP", UP),
    ("DOWN", DOWN),
    ("LEFT", LEFT),
    ("RIGHT", RIGHT),
    ("LEFT_SHOULDER", LEFT_SHOULDER),
    ("RIGHT_SHOULDER", RIGHT_SHOULDER),
    ("LEFT_STICK", LEFT_STICK),
    ("RIGHT_STICK", RIGHT_STICK),
];

const PRESS: Duration = Duration::from_millis(150);

#[derive(Clone, Copy, Debug, PartialEq)]
enum When {
    Seconds(Duration),
    Frame(u64),
    /// After the control anchor.
    Anchor(Duration),
    /// Frames begun after the control anchor.
    AnchorFrame(u64),
}

/// The control anchor: when the game's control gate first opened (the
/// player in the world, controllable for 5 s; apps/larp `route.rs`). A
/// recording ([`super::record`]) and its replay time their steps from it, so
/// both line up whatever loading and cutscenes took.
static ANCHOR: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
/// The frames begun ([`larp_gpu::frame::current`]) when the anchor was set.
static ANCHOR_FRAME: std::sync::OnceLock<u64> = std::sync::OnceLock::new();

/// Sets the control anchor to now, the first time only.
pub(super) fn set_anchor() {
    if ANCHOR.set(Instant::now()).is_ok() {
        let frame = frames();
        let _ = ANCHOR_FRAME.set(frame);
        let fixed = clock::fixed();
        if fixed && !clock::started() {
            tracing::warn!("input: the control anchor is set before the fixed clock started; `cf` counts from its start");
        }
        tracing::info!(frame, main_loop = fixed, "input: the control anchor is set (c0)");
    }
}

/// What `cf<frames>` counts: frames begun ([`larp_gpu::frame::current`]), or
/// under `LARP_FIXED_CLOCK` the title's main-loop iterations.
fn frames() -> u64 {
    if clock::fixed() { clock::loops() } else { larp_gpu::frame::current() }
}

/// Frames begun since the control anchor, once set; main-loop iterations
/// under `LARP_FIXED_CLOCK`.
pub(super) fn anchor_frames() -> Option<u64> {
    ANCHOR_FRAME.get().map(|f0| frames().saturating_sub(*f0))
}

/// The control anchor, once set.
pub(super) fn anchor() -> Option<Instant> {
    ANCHOR.get().copied()
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum What {
    Press(u32, Duration),
    Down(u32),
    Up(u32),
    /// Left (0) or right (1), x, y.
    Stick(usize, f32, f32),
    Trigger(usize, f32),
    KeyDown(KeyState),
    KeyUp(u8),
    KeyPress(u8, Duration),
    Mouse(i32, i32),
    Wheel(i32),
    MouseButtons(u32),
    Capture(bool),
    Shot,
}

impl What {
    /// Whether the step acts on pad slot 0 (which it then connects).
    fn pad(&self) -> bool {
        matches!(self, What::Press(..) | What::Down(_) | What::Up(_) | What::Stick(..) | What::Trigger(..))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Step {
    when: When,
    what: What,
}

fn button_name(bit: u32) -> &'static str {
    BUTTONS.iter().find(|b| b.1 == bit).map_or("?", |b| b.0)
}

fn side_name(side: usize) -> &'static str {
    if side == 0 { "l" } else { "r" }
}

impl fmt::Display for What {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            What::Press(b, held) => write!(f, "press {} {} ms", button_name(b), held.as_millis()),
            What::Down(b) => write!(f, "down {}", button_name(b)),
            What::Up(b) => write!(f, "up {}", button_name(b)),
            What::Stick(s, x, y) => write!(f, "stick {} {x} {y}", side_name(s)),
            What::Trigger(s, v) => write!(f, "trigger {} {v}", side_name(s)),
            What::KeyDown(k) => write!(
                f,
                "key down {} {} {} {}",
                k.virtual_key,
                k.scan_code,
                k.code_point,
                u8::from(k.dead_key)
            ),
            What::KeyUp(vk) => write!(f, "key up {vk}"),
            What::KeyPress(vk, held) => write!(f, "keypress {vk} {}", held.as_millis()),
            What::Mouse(dx, dy) => write!(f, "mouse {dx} {dy}"),
            What::Wheel(d) => write!(f, "wheel {d}"),
            What::MouseButtons(m) => write!(f, "mbuttons {m}"),
            What::Capture(on) => write!(f, "capture {}", u8::from(on)),
            What::Shot => write!(f, "shot"),
        }
    }
}

fn number<T: std::str::FromStr>(word: &str, what: &str) -> Result<T, String> {
    word.parse::<T>().map_err(|_| format!("`{word}` is no {what}"))
}

fn hold(word: &str) -> Result<Duration, String> {
    word.parse::<u64>()
        .ok()
        .filter(|&ms| ms > 0)
        .map(Duration::from_millis)
        .ok_or_else(|| format!("`{word}` is no hold in milliseconds"))
}

fn seconds(word: &str, number: &str) -> Result<Duration, String> {
    number
        .parse::<f64>()
        .ok()
        .filter(|s| *s >= 0.0)
        .and_then(|s| Duration::try_from_secs_f64(s).ok())
        .ok_or_else(|| format!("bad time `{word}`"))
}

fn when(word: &str) -> Result<When, String> {
    if let Some(frames) = word.strip_prefix("cf") {
        frames
            .parse()
            .map(When::AnchorFrame)
            .map_err(|_| format!("bad frame `{word}`"))
    } else if let Some(after) = word.strip_prefix('c') {
        seconds(word, after).map(When::Anchor)
    } else if let Some(frame) = word.strip_prefix('f') {
        frame
            .parse()
            .map(When::Frame)
            .map_err(|_| format!("bad frame `{word}`"))
    } else if let Some(seconds) = word.strip_suffix('s') {
        seconds
            .parse::<f64>()
            .ok()
            .filter(|s| *s >= 0.0)
            .and_then(|s| Duration::try_from_secs_f64(s).ok())
            .map(When::Seconds)
            .ok_or_else(|| format!("bad time `{word}`"))
    } else {
        Err(format!("`{word}` is no time (`<seconds>s`, `f<frame>`, `c<seconds>` or `cf<frames>`)"))
    }
}

fn button(word: &str) -> Result<u32, String> {
    BUTTONS
        .iter()
        .find(|b| b.0.eq_ignore_ascii_case(word))
        .map(|b| b.1)
        .ok_or_else(|| format!("unknown button `{word}`"))
}

fn side(word: &str) -> Result<usize, String> {
    match word {
        "l" | "L" => Ok(0),
        "r" | "R" => Ok(1),
        _ => Err(format!("`{word}` is neither l nor r")),
    }
}

fn level(word: &str, low: f32) -> Result<f32, String> {
    word.parse::<f32>()
        .ok()
        .filter(|v| (low..=1.0).contains(v))
        .ok_or_else(|| format!("`{word}` is not a number from {low} to 1"))
}

fn what(words: &[&str]) -> Result<What, String> {
    Ok(match words {
        ["press", b] => What::Press(button(b)?, PRESS),
        ["press", b, ms] => {
            let ms = ms
                .parse::<u64>()
                .ok()
                .filter(|&ms| ms > 0)
                .ok_or_else(|| format!("`{ms}` is no hold in milliseconds"))?;
            What::Press(button(b)?, Duration::from_millis(ms))
        }
        ["down", b] => What::Down(button(b)?),
        ["up", b] => What::Up(button(b)?),
        ["stick", s, x, y] => What::Stick(side(s)?, level(x, -1.0)?, level(y, -1.0)?),
        ["trigger", s, v] => What::Trigger(side(s)?, level(v, 0.0)?),
        ["key", "down", vk, scan, ch, dead] => What::KeyDown(KeyState {
            virtual_key: number(vk, "virtual key")?,
            scan_code: number(scan, "scan code")?,
            code_point: number(ch, "code point")?,
            dead_key: number::<u8>(dead, "dead-key flag")? != 0,
        }),
        ["key", "up", vk] => What::KeyUp(number(vk, "virtual key")?),
        ["keypress", vk] => What::KeyPress(number(vk, "virtual key")?, PRESS),
        ["keypress", vk, ms] => What::KeyPress(number(vk, "virtual key")?, hold(ms)?),
        ["mouse", dx, dy] => What::Mouse(number(dx, "motion")?, number(dy, "motion")?),
        ["wheel", d] => What::Wheel(number(d, "wheel delta")?),
        ["mbuttons", m] => What::MouseButtons(number(m, "button mask")?),
        ["capture", on] => What::Capture(number::<u8>(on, "0 or 1")? != 0),
        ["shot"] => What::Shot,
        _ => {
            return Err(
                "not a step (press, down, up, stick, trigger, key, keypress, mouse, wheel, mbuttons, capture, shot)".into(),
            );
        }
    })
}

/// The steps of a script, or the first bad line (from 1) and what is wrong.
/// A UTF-8 byte order mark before the first line is skipped.
fn parse(text: &str) -> Result<Vec<Step>, (usize, String)> {
    let mut steps = Vec::new();
    for (i, line) in text.trim_start_matches('\u{FEFF}').lines().enumerate() {
        let line = line.split('#').next().unwrap_or_default();
        let words: Vec<&str> = line.split_whitespace().collect();
        let Some((first, rest)) = words.split_first() else {
            continue;
        };
        let step = when(first).and_then(|when| what(rest).map(|what| Step { when, what }));
        steps.push(step.map_err(|e| (i + 1, e))?);
    }
    Ok(steps)
}

/// How many steps `text` holds, for the recorder's tests.
#[cfg(test)]
pub(super) fn parse_for_tests(text: &str) -> Result<usize, (usize, String)> {
    parse(text).map(|s| s.len())
}

#[cfg(test)]
mod parse_tests {
    use super::{What, When, X, parse};
    use std::time::Duration;

    /// PowerShell 5's `-Encoding UTF8` and Notepad's "UTF-8 with BOM" start the file
    /// with a byte order mark; the first step is still read.
    #[test]
    fn a_byte_order_mark_does_not_refuse_the_script() {
        let steps = parse("\u{FEFF}1s press X\r\nf10 down X\r\n").expect("the script is read");
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].when, When::Seconds(Duration::from_secs(1)));
        assert_eq!(steps[0].what, What::Press(X, Duration::from_millis(150)));
        assert_eq!(steps[1].when, When::Frame(10));
        // A bad line is still named by its number.
        assert_eq!(parse("\u{FEFF}1s press X\nnope\n").unwrap_err().0, 2);
    }

    #[test]
    fn anchor_times_read() {
        let steps = parse("c2.5 down X\nc0 up X\n").expect("the script is read");
        assert_eq!(steps[0].when, When::Anchor(Duration::from_millis(2500)));
        assert_eq!(steps[1].when, When::Anchor(Duration::ZERO));
        assert!(parse("c-1 down X\n").is_err());
    }

    #[test]
    fn anchor_frames_read() {
        let steps = parse("cf12 mouse 3 -4 # c0.512\ncf0 key up 87\n").expect("the script is read");
        assert_eq!(steps[0].when, When::AnchorFrame(12));
        assert_eq!(steps[0].what, What::Mouse(3, -4));
        assert_eq!(steps[1].when, When::AnchorFrame(0));
        assert!(parse("cfx up X\n").is_err());
    }
}

/// When a press is let go: at a moment, or under `LARP_FIXED_CLOCK` (a
/// `cf` step's) at a main-loop iteration.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Due {
    At(Instant),
    Loop(u64),
}

impl Due {
    /// Due on the poll thread at `now`.
    fn at(self, now: Instant) -> bool {
        matches!(self, Due::At(at) if at <= now)
    }

    /// Due at main-loop iteration `n`.
    fn at_loop(self, n: u64) -> bool {
        matches!(self, Due::Loop(at) if at <= n)
    }
}

/// The host's input with the script's pad on host slot 0.
struct Scripted {
    host: Box<dyn Source>,
    started: Instant,
    /// Steps still to happen, in file order.
    pending: Vec<Step>,
    buttons: u32,
    /// A press's release: when, and the button.
    releases: Vec<(Due, u32)>,
    sticks: [Option<(f32, f32)>; 2],
    triggers: [Option<f32>; 2],
    /// `LARP_INPUT_CONTROL`: a file another process appends steps to
    /// (without a time: each happens when read); how far it was read, and
    /// when it was last looked at.
    control: Option<(std::path::PathBuf, u64, Instant)>,
    /// Keys the script holds, on top of the host's.
    keys: Vec<KeyState>,
    /// A keypress's release: when, and the virtual key.
    key_releases: Vec<(Due, u8)>,
    /// Whether pad slot 0 is the script's (a pad step was seen).
    uses_pad: bool,
    /// `LARP_FIXED_CLOCK`: `cf` steps, and their releases, happen at the
    /// main loop's boundaries ([`Scripted::main_loop`]), not in the poll.
    loop_locked: bool,
}

impl Scripted {
    fn new(host: Box<dyn Source>, started: Instant, steps: Vec<Step>, control: Option<(std::path::PathBuf, u64, Instant)>) -> Self {
        let uses_pad = steps.iter().any(|s| s.what.pad());
        Scripted {
            host,
            started,
            pending: steps,
            buttons: 0,
            releases: Vec::new(),
            sticks: [None; 2],
            triggers: [None; 2],
            control,
            keys: Vec::new(),
            key_releases: Vec::new(),
            uses_pad,
            loop_locked: clock::fixed(),
        }
    }

    fn key_down(&mut self, key: KeyState) {
        self.keys.retain(|k| k.virtual_key != key.virtual_key);
        self.keys.push(key);
        self.key_releases.retain(|&(_, vk)| vk != key.virtual_key);
    }

    fn key_up(&mut self, vk: u8) {
        self.keys.retain(|k| k.virtual_key != vk);
        self.key_releases.retain(|&(_, v)| v != vk);
    }

    /// Steps appended to the control file since the last look (every
    /// 100 ms), due now. A bad line is logged and skipped.
    fn read_control(&mut self) {
        use std::io::{Read, Seek, SeekFrom};
        let Some((path, offset, looked)) = &mut self.control else { return };
        if looked.elapsed() < Duration::from_millis(100) {
            return;
        }
        *looked = Instant::now();
        let Ok(mut f) = std::fs::File::open(&*path) else { return };
        if f.seek(SeekFrom::Start(*offset)).is_err() {
            return;
        }
        let mut text = String::new();
        if f.read_to_string(&mut text).is_err() {
            return;
        }
        // Whole lines only: a line still being written waits for the next look.
        let Some(end) = text.rfind('\n') else { return };
        *offset += end as u64 + 1;
        let now = self.started.elapsed();
        for line in text[..end].lines() {
            let line = line.split('#').next().unwrap_or_default();
            let words: Vec<&str> = line.split_whitespace().collect();
            if words.is_empty() {
                continue;
            }
            match what(&words) {
                Ok(what) => {
                    tracing::info!("input control: {what}");
                    self.uses_pad |= what.pad();
                    self.pending.push(Step { when: When::Seconds(now), what });
                }
                Err(e) => tracing::warn!("input control: `{line}` skipped: {e}"),
            }
        }
    }

    /// Brings the script up to now: releases first, so a press made in this
    /// poll is seen down by at least one reading.
    fn advance(&mut self) {
        let now = Instant::now();
        self.release(|due| due.at(now));
        self.read_control();
        if self.pending.is_empty() {
            return;
        }
        let elapsed = now.saturating_duration_since(self.started);
        let frame = larp_gpu::frame::current();
        let loop_locked = self.loop_locked;
        let due = |s: &Step| match s.when {
            When::Seconds(at) => elapsed >= at,
            When::Frame(at) => frame >= at,
            When::Anchor(at) => anchor().is_some_and(|a| now.saturating_duration_since(a) >= at),
            When::AnchorFrame(at) => !loop_locked && anchor_frames().is_some_and(|f| f >= at),
        };
        let (due, left): (Vec<Step>, Vec<Step>) =
            std::mem::take(&mut self.pending).into_iter().partition(due);
        self.pending = left;
        for step in due {
            tracing::debug!(
                "input script: frame {frame}, {:.1} s: {}",
                elapsed.as_secs_f64(),
                step.what
            );
            self.apply(step.what, |held| Due::At(now + held));
        }
    }

    /// Lets go of the presses and keypresses `due` says are due; whether any.
    fn release(&mut self, due: impl Fn(Due) -> bool) -> bool {
        let mut any = false;
        let buttons = &mut self.buttons;
        self.releases.retain(|&(at, bit)| {
            let due = due(at);
            if due {
                *buttons &= !bit;
                any = true;
            }
            !due
        });
        let keys = &mut self.keys;
        self.key_releases.retain(|&(at, vk)| {
            let due = due(at);
            if due {
                keys.retain(|k| k.virtual_key != vk);
                any = true;
            }
            !due
        });
        any
    }

    /// Main-loop iteration `n` under `LARP_FIXED_CLOCK`, `since_anchor` of
    /// them after the control anchor: releases due at it first, then the
    /// `cf` steps due, a press held for `hold` iterations. Whether anything
    /// happened.
    fn run_loop(&mut self, n: u64, since_anchor: Option<u64>, hold: impl Fn(Duration) -> u64) -> bool {
        let mut changed = self.release(|due| due.at_loop(n));
        let Some(since) = since_anchor else { return changed };
        let due = |s: &Step| matches!(s.when, When::AnchorFrame(at) if since >= at);
        if !self.pending.iter().any(due) {
            return changed;
        }
        let (due, left): (Vec<Step>, Vec<Step>) =
            std::mem::take(&mut self.pending).into_iter().partition(due);
        self.pending = left;
        for step in due {
            tracing::debug!("input script: main loop {n} (cf{since}): {}", step.what);
            self.apply(step.what, |held| Due::Loop(n + hold(held)));
            changed = true;
        }
        changed
    }

    /// Makes a step; `release` gives when a press held so long is let go.
    fn apply(&mut self, what: What, release: impl Fn(Duration) -> Due) {
        // A button's latest step decides when it goes up: a release an
        // earlier press left pending is dropped.
        match what {
            What::Press(bit, held) => {
                self.buttons |= bit;
                self.releases.retain(|&(_, b)| b != bit);
                self.releases.push((release(held), bit));
            }
            What::Down(bit) => {
                self.buttons |= bit;
                self.releases.retain(|&(_, b)| b != bit);
            }
            What::Up(bit) => {
                self.buttons &= !bit;
                self.releases.retain(|&(_, b)| b != bit);
            }
            What::Stick(s, x, y) => self.sticks[s] = (x != 0.0 || y != 0.0).then_some((x, y)),
            What::Trigger(s, v) => self.triggers[s] = (v != 0.0).then_some(v),
            What::KeyDown(key) => self.key_down(key),
            What::KeyUp(vk) => self.key_up(vk),
            What::KeyPress(vk, held) => {
                self.key_down(KeyState { scan_code: 0, code_point: 0, virtual_key: vk, dead_key: false });
                self.key_releases.push((release(held), vk));
            }
            What::Mouse(dx, dy) => mouse::inject_motion(dx, dy),
            What::Wheel(d) => mouse::inject_wheel(d),
            What::MouseButtons(m) => mouse::inject_buttons(m),
            What::Capture(on) => mouse::inject_capture(on),
            What::Shot => {
                let picture = larp_gpu::capture::key();
                tracing::info!(frames = anchor_frames(), picture, "input script: shot (frame-<picture>.png)");
            }
        }
    }

    /// The host pad with the script's state on top.
    fn over(&self, pad: PadState) -> PadState {
        let [(left_x, left_y), (right_x, right_y)] = [
            self.sticks[0].unwrap_or((pad.left_x, pad.left_y)),
            self.sticks[1].unwrap_or((pad.right_x, pad.right_y)),
        ];
        PadState {
            buttons: pad.buttons | self.buttons,
            left_trigger: self.triggers[0].unwrap_or(pad.left_trigger),
            right_trigger: self.triggers[1].unwrap_or(pad.right_trigger),
            left_x,
            left_y,
            right_x,
            right_y,
        }
    }
}

impl Source for Scripted {
    fn main_loop(&mut self, n: u64) -> bool {
        self.loop_locked && self.run_loop(n, anchor_frames(), clock::loops_for)
    }
    fn pad(&mut self, slot: usize) -> Option<PadState> {
        let host = self.host.pad(slot);
        if slot != 0 {
            return host;
        }
        self.advance();
        if !self.uses_pad {
            return host;
        }
        Some(self.over(host.unwrap_or_default()))
    }
    fn keys(&mut self) -> Vec<super::KeyState> {
        let mut keys = self.host.keys();
        for key in &self.keys {
            if !keys.iter().any(|k| k.virtual_key == key.virtual_key) {
                keys.push(*key);
            }
        }
        keys
    }
    fn rumbler(&self) -> super::Rumbler {
        self.host.rumbler()
    }
}

/// When the process was created; the script's seconds count from it.
fn process_start() -> Instant {
    use std::time::{SystemTime, UNIX_EPOCH};
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: our own process and four valid out pointers.
    let ok = unsafe {
        GetProcessTimes(
            GetCurrentProcess(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    };
    let now = Instant::now();
    // FILETIME: 100 ns units since 1601, 11,644,473,600 s before 1970.
    let created = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
    let created = Duration::from_nanos(created.saturating_mul(100));
    let since_1601 = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        + Duration::from_secs(11_644_473_600);
    let start = since_1601
        .checked_sub(created)
        .filter(|_| ok != 0 && created != Duration::ZERO)
        .and_then(|age| now.checked_sub(age));
    match start {
        Some(start) => start,
        None => {
            tracing::warn!("input script: no process start time; seconds count from now");
            now
        }
    }
}

/// The host's input, with the script `LARP_INPUT_SCRIPT` names played on
/// slot 0, and steps appended to the file `LARP_INPUT_CONTROL` names
/// played as they come; the host's alone when neither is set (or the script
/// is unreadable or has a bad line).
pub(super) fn wrap(host: Box<dyn Source>) -> Box<dyn Source> {
    let control = std::env::var_os("LARP_INPUT_CONTROL").filter(|p| !p.is_empty()).map(std::path::PathBuf::from);
    let script = std::env::var_os("LARP_INPUT_SCRIPT").filter(|p| !p.is_empty()).map(std::path::PathBuf::from);
    if control.is_none() && script.is_none() {
        return host;
    }
    let mut steps = Vec::new();
    if let Some(path) = &script {
        let parsed = std::fs::read_to_string(path).map_err(|e| e.to_string()).and_then(|text| {
            parse(&text).map_err(|(line, e)| format!("line {line}: {e}"))
        });
        match parsed {
            Ok(s) => steps = s,
            Err(e) => {
                tracing::warn!(path = %path.display(), "input script: refused, none is played: {e}");
                if control.is_none() {
                    return host;
                }
            }
        }
    }
    let started = process_start();
    // Steps already in the control file belong to an earlier run: start at its end.
    let control = control.map(|path| {
        let end = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        (path, end, Instant::now())
    });
    tracing::info!(
        script = ?script,
        steps = steps.len(),
        control = ?control.as_ref().map(|c| &c.0),
        process_age_s = format_args!("{:.1}", started.elapsed().as_secs_f64()),
        pad = steps.iter().any(|s| s.what.pad()),
        "input script: played (pad slot 0 connected once a pad step is seen; keys and mouse beside it)"
    );
    Box::new(Scripted::new(host, started, steps, control))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoPad;

    impl Source for NoPad {
        fn pad(&mut self, _: usize) -> Option<PadState> {
            None
        }
        fn keys(&mut self) -> Vec<super::super::KeyState> {
            Vec::new()
        }
        fn rumbler(&self) -> super::super::Rumbler {
            Box::new(|_, _, _| {})
        }
    }

    fn scripted(text: &str) -> Scripted {
        Scripted::new(Box::new(NoPad), Instant::now(), parse(text).unwrap(), None)
    }

    #[test]
    fn keys_are_held_and_let_go_and_no_pad_appears_without_pad_steps() {
        let mut s = scripted("0s key down 87 17 119 0\n0s keypress 13 1\n");
        assert_eq!(s.pad(0), None, "a keyboard script connects no pad");
        let held: Vec<u8> = s.keys().iter().map(|k| k.virtual_key).collect();
        assert_eq!(held, [87, 13]);
        assert_eq!(s.keys()[0].scan_code, 17);
        std::thread::sleep(Duration::from_millis(20));
        let _ = s.pad(0);
        let held: Vec<u8> = s.keys().iter().map(|k| k.virtual_key).collect();
        assert_eq!(held, [87], "the keypress is let go after its hold");
        let mut s = scripted("0s key down 87 17 119 0\n0s key up 87\n");
        let _ = s.pad(0);
        assert!(s.keys().is_empty());
        // A pad step connects the pad.
        let mut s = scripted("0s press A\n");
        assert!(s.pad(0).is_some());
    }

    #[test]
    fn mouse_steps_read_and_print_back() {
        let text = "c1 mouse -12 7\nc1 wheel -120\nc1 mbuttons 3\nc1 capture 1\nc1 key down 65 30 97 0\nc1 key up 65\nc1 keypress 13 3000\n";
        let steps = parse(text).expect("read");
        let back: Vec<String> = steps.iter().map(|s| s.what.to_string()).collect();
        assert_eq!(
            back,
            ["mouse -12 7", "wheel -120", "mbuttons 3", "capture 1", "key down 65 30 97 0", "key up 65", "keypress 13 3000"]
        );
    }

    #[test]
    fn frame_locked_steps_happen_at_the_main_loop_and_hold_for_iterations() {
        let mut s = scripted("cf2 press A 150\ncf2 keypress 13 100\ncf3 key down 87 17 119 0\n0s press B 10000\n");
        s.loop_locked = true;
        s.advance();
        assert_eq!(s.buttons, B, "the poll makes the timed step and leaves `cf` steps to the main loop");
        let held = |s: &Scripted| s.keys.iter().map(|k| k.virtual_key).collect::<Vec<u8>>();
        // 50 ms an iteration.
        let hold = |d: Duration| (d.as_millis() as u64).div_ceil(50);
        assert!(!s.run_loop(10, None, hold), "nothing before the anchor");
        assert!(!s.run_loop(11, Some(1), hold));
        assert!(s.run_loop(12, Some(2), hold));
        assert_eq!(s.buttons, A | B);
        assert_eq!(held(&s), [13]);
        s.advance();
        assert_eq!((s.buttons, held(&s)), (A | B, vec![13]), "the poll lets go of no iteration's press");
        assert!(s.run_loop(13, Some(3), hold));
        assert_eq!(held(&s), [13, 87]);
        assert!(s.run_loop(14, Some(4), hold), "100 ms: two iterations");
        assert_eq!((s.buttons, held(&s)), (A | B, vec![87]));
        assert!(s.run_loop(15, Some(5), hold), "150 ms: three");
        assert_eq!(s.buttons, B);
        assert!(!s.run_loop(16, Some(6), hold));
        assert!(s.pending.is_empty());
    }

    #[test]
    fn a_held_button_outlasts_an_earlier_press_of_it() {
        // `down` holds the button until an `up`: the release a `press` of the
        // same button left pending must not let it go.
        let mut s = scripted("0s press A 1\n0s down A\n");
        s.advance();
        std::thread::sleep(Duration::from_millis(20));
        s.advance();
        assert_eq!(s.buttons & A, A);

        // A second press holds the button for its own time from when it is made.
        let mut s = scripted("0s press B 1\n0s press B 10000\n");
        s.advance();
        std::thread::sleep(Duration::from_millis(20));
        s.advance();
        assert_eq!(s.buttons & B, B);
    }
}
