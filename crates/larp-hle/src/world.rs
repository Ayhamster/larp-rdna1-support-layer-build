//! In-game time and sky controls for the optional World Controls mode.
//! The input thread edits a draft. Only the existing elected script thread
//! can issue a native call, and only in response to a fresh confirmation.
use crate::settings::{BACK, CONFIRM, DOWN, LEFT, RIGHT, TOGGLE, UP};
use larp_gpu::overlay::{self, Band, Panel, Row, Span, Tone};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

const PRESETS: &[(&str, u16)] = &[
    ("Midnight", 0),
    ("Dawn", 5 * 60 + 45),
    ("Morning", 8 * 60),
    ("Noon", 12 * 60),
    ("Afternoon", 15 * 60 + 30),
    ("Golden hour", 18 * 60),
    ("Sunset", 19 * 60 + 15),
    ("Dusk", 20 * 60),
    ("Night", 22 * 60),
];
const OPEN: u32 = 1 << 20;
const ROWS: usize = 5;
const FRESH: Duration = Duration::from_secs(2);
static ENABLED: AtomicBool = AtomicBool::new(false);
static MENU: LazyLock<Mutex<Menu>> = LazyLock::new(|| Mutex::new(Menu::default()));

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Time(u16),
    Pause(bool),
    Sunny,
    Natural,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Sky {
    #[default]
    Unavailable,
    Natural,
    Scripted,
    Awaiting(Instant),
    Sunny(i32),
    Releasing(i32, Instant),
}

impl Sky {
    // Observe the effect of our command on the checked weather thread. Never
    // claim an existing story lock. Discard ownership if another type takes over.
    fn update(&mut self, now: Instant, forced: i32, scripted: bool, ready: bool) -> bool {
        let mut release = false;
        *self = match *self {
            _ if scripted => Self::Scripted,
            Self::Awaiting(t) if now.saturating_duration_since(t) < FRESH && ready => {
                if forced >= 0 {
                    Self::Sunny(forced)
                } else {
                    *self
                }
            }
            Self::Sunny(id) if forced == id => *self,
            Self::Releasing(id, t) if forced == id => {
                release = ready && now.saturating_duration_since(t) < FRESH;
                if release {
                    Self::Unavailable
                } else {
                    Self::Sunny(id)
                }
            }
            _ if forced != -1 => Self::Scripted,
            _ => Self::Natural,
        };
        release
    }
}

struct Menu {
    opened: bool,
    swallow: Option<Instant>,
    last: u32,
    repeat: Option<Instant>,
    row: usize,
    preset: usize,
    draft: u16,
    live: Option<u16>,
    paused: bool,
    sky: Sky,
    ready: bool,
    failed: bool,
    request: Option<(Command, Instant)>,
    busy: bool,
    note: &'static str,
    dirty: bool,
}

impl Default for Menu {
    fn default() -> Self {
        Self {
            opened: false,
            swallow: None,
            last: 0,
            repeat: None,
            row: 0,
            preset: 3,
            draft: 720,
            live: None,
            paused: false,
            sky: Sky::Unavailable,
            ready: false,
            failed: false,
            request: None,
            busy: false,
            note: "",
            dirty: false,
        }
    }
}

fn lock() -> MutexGuard<'static, Menu> {
    MENU.lock().unwrap_or_else(|e| e.into_inner())
}

fn clock(m: u16) -> String {
    format!("{:02}:{:02}", m / 60, m % 60)
}

impl Menu {
    fn panel(&self) -> Panel {
        const COLS: u16 = 44;
        let mut rows = Vec::new();
        let mut row = |band: Band, label: &str, value: &str, tone: Tone| {
            let mut spans = vec![Span {
                column: 0,
                text: label.into(),
                tone,
            }];
            if !value.is_empty() {
                spans.push(Span {
                    column: COLS - value.len() as u16,
                    text: value.into(),
                    tone: Tone::Value,
                });
            }
            rows.push(Row { band, spans });
        };
        let live = self.live.map(clock).unwrap_or_else(|| "--:--".to_string());
        row(
            Band::Title,
            "WORLD CONTROLS",
            &format!("Local time  {live}"),
            Tone::Heading,
        );
        let selected = if self.row == 0 {
            PRESETS[self.preset].1
        } else {
            self.draft
        };
        row(
            Band::Head,
            &clock(selected),
            if self.paused {
                "Clock held"
            } else {
                "Time of day"
            },
            Tone::Text,
        );
        row(Band::Rule, "", "", Tone::Dim);
        let sky = match self.sky {
            Sky::Unavailable => "Unavailable",
            Sky::Natural => "Make sunny",
            Sky::Scripted => "Game controlled",
            Sky::Awaiting(_) | Sky::Releasing(..) => "Checking...",
            Sky::Sunny(_) => "Restore automatic",
        };
        let options = [
            ("Preset", PRESETS[self.preset].0.to_string()),
            ("Hour", format!("{:02}", self.draft / 60)),
            ("Minute", format!("{:02}", self.draft % 60)),
            (
                "Clock",
                if self.paused { "Resume" } else { "Freeze" }.to_string(),
            ),
            ("Weather", sky.to_string()),
        ];
        for (i, (label, value)) in options.iter().enumerate() {
            let active = self.row == i;
            let label = if active {
                format!("> {label}")
            } else {
                format!("  {label}")
            };
            let value = if active && i < 3 {
                format!("< {value} >")
            } else {
                value.clone()
            };
            row(
                if active { Band::Selected } else { Band::Plain },
                &label,
                &value,
                Tone::Text,
            );
        }
        row(Band::Rule, "", "", Tone::Dim);
        let status = if self.failed {
            "Controls stopped. Check the play log."
        } else if !self.ready {
            "Waiting for free roam..."
        } else if self.busy || self.request.is_some() {
            "Applying..."
        } else if !self.note.is_empty() {
            self.note
        } else {
            "Up/down select    Left/right adjust"
        };
        row(Band::Plain, status, "", Tone::Now);
        row(Band::Plain, "Enter / A  Apply", "Esc / B  Close", Tone::Dim);
        Panel {
            columns: COLS,
            rows,
        }
    }

    fn adjust(&mut self, step: i32) {
        let wrap = |n: usize, by: usize| (n as i32 + step).rem_euclid(by as i32) as usize;
        match self.row {
            0 => {
                self.preset = wrap(self.preset, PRESETS.len());
                self.draft = PRESETS[self.preset].1;
            }
            1 => self.draft = wrap(usize::from(self.draft / 60), 24) as u16 * 60 + self.draft % 60,
            2 => self.draft = (i32::from(self.draft) + step).rem_euclid(1440) as u16,
            _ => (),
        }
    }

    fn confirm(&mut self, now: Instant) {
        if !self.ready || self.failed || self.busy || self.request.is_some() {
            return;
        }
        let action = match self.row {
            0 => {
                self.draft = PRESETS[self.preset].1;
                Command::Time(self.draft)
            }
            1 | 2 => Command::Time(self.draft),
            3 => Command::Pause(!self.paused),
            _ => match self.sky {
                Sky::Natural => Command::Sunny,
                Sky::Sunny(_) => Command::Natural,
                _ => {
                    self.note = "Weather unavailable or held by the game.";
                    return;
                }
            },
        };
        self.request = Some((action, now));
    }

    fn poll(&mut self, keys: u32, settings_open: bool, now: Instant) -> bool {
        let edge = keys & !self.last;
        self.last = keys;
        if !self.opened {
            if let Some(end) = self.swallow {
                if keys == 0 || now >= end {
                    self.swallow = None;
                }
                return true;
            }
            if settings_open || keys & TOGGLE != 0 || edge & OPEN == 0 {
                return false;
            }
            self.opened = true;
            self.dirty = true;
            self.note = "";
            self.repeat = None;
            if let Some(m) = self.live {
                self.draft = m;
            }
            return true;
        }
        if edge & (OPEN | BACK | TOGGLE) != 0 || settings_open {
            self.opened = false;
            self.swallow = Some(now + Duration::from_millis(700));
            self.request = None;
            return true;
        }
        let lr = keys & (LEFT | RIGHT);
        let again = self.repeat.is_some_and(|t| now >= t);
        if lr == 0 || lr == (LEFT | RIGHT) {
            self.repeat = None;
        }
        if edge & (UP | DOWN) != 0 {
            self.row = (self.row + if edge & UP != 0 { ROWS - 1 } else { 1 }) % ROWS;
            self.repeat = None;
        } else if (lr == LEFT || lr == RIGHT) && (edge & lr != 0 || again) {
            self.adjust(if lr == LEFT { -1 } else { 1 });
            self.repeat = Some(now + Duration::from_millis(if again { 85 } else { 360 }));
        } else if edge & CONFIRM != 0 {
            self.confirm(now);
            self.dirty = true;
            return true;
        } else {
            return true;
        }
        self.note = "";
        self.dirty = true;
        true
    }

    fn take(&mut self, ready: bool, now: Instant) -> Option<Command> {
        self.dirty |= self.ready != ready;
        self.ready = ready;
        let (cmd, when) = self.request.take()?;
        self.dirty = true;
        if !ready || !self.opened || self.failed || now.saturating_duration_since(when) >= FRESH {
            self.note = "Request expired. Try again in free roam.";
            return None;
        }
        match cmd {
            Command::Sunny if self.sky != Sky::Natural => return None,
            Command::Natural if !matches!(self.sky, Sky::Sunny(_)) => return None,
            _ => (),
        }
        self.busy = true;
        Some(cmd)
    }
}

pub fn enable() {
    ENABLED.store(true, Ordering::Release);
    tracing::info!("World controls enabled. Press F4 or LB + RB + right stick.");
}

pub(crate) fn enabled() -> bool {
    ENABLED.load(Ordering::Acquire)
}

pub(crate) fn input(held: u32, toggle: bool) -> bool {
    if !enabled() {
        return false;
    }
    let mut m = lock();
    let was = m.opened;
    let settings = crate::settings::is_open();
    let taken = m.poll(
        held | if toggle { OPEN } else { 0 },
        settings,
        Instant::now(),
    );
    if m.opened && m.dirty {
        overlay::show(m.panel());
        m.dirty = false;
    } else if was && !m.opened && !settings {
        overlay::hide();
    }
    taken
}

pub fn next(ready: bool) -> Option<Command> {
    lock().take(ready, Instant::now())
}

pub fn finished(command: Command, valid: bool) {
    let mut m = lock();
    m.busy = false;
    m.dirty = true;
    if !valid {
        m.note = "No active player. Try again in free roam.";
        return;
    }
    tracing::info!(?command, "World controls applied");
    m.note = match command {
        Command::Time(_) => "Time set.",
        Command::Pause(paused) => {
            m.paused = paused;
            if paused {
                "Clock frozen. Gameplay continues."
            } else {
                "Clock resumed."
            }
        }
        Command::Sunny => {
            m.sky = Sky::Awaiting(Instant::now());
            "Sunshine requested."
        }
        Command::Natural => {
            if let Sky::Sunny(id) = m.sky {
                m.sky = Sky::Releasing(id, Instant::now());
            }
            "Automatic weather requested."
        }
    };
}

pub fn failed() {
    if enabled() {
        let mut m = lock();
        m.failed = true;
        m.ready = false;
        m.busy = false;
        m.request = None;
        m.dirty = true;
    }
}

// Only the weather update thread calls this. No title work under the UI lock.
pub(crate) fn observe(time: u16, forced: i32, scripted: bool) -> bool {
    let mut m = lock();
    let before = m.sky;
    let ready = m.ready;
    let release = m.sky.update(Instant::now(), forced, scripted, ready);
    m.dirty |= m.live != Some(time) || before != m.sky;
    m.live = Some(time);
    release
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opened() -> Menu {
        let mut m = Menu::default();
        assert_eq!(m.take(true, Instant::now()), None);
        assert!(m.poll(OPEN, false, Instant::now()));
        assert!(m.opened);
        m.poll(0, false, Instant::now());
        m
    }

    #[test]
    fn only_confirm_applies_a_preset_once() {
        let mut m = opened();
        let now = Instant::now();
        for _ in 0..3 {
            m.poll(RIGHT, false, now);
            m.poll(0, false, now);
        }
        assert_eq!(m.draft, 19 * 60 + 15);
        assert_eq!(m.take(true, now), None);
        m.poll(CONFIRM, false, now);
        assert_eq!(m.take(true, now), Some(Command::Time(1155)));
        m.busy = false;
        m.poll(CONFIRM, false, now + FRESH);
        assert_eq!(m.take(true, now + FRESH), None);
    }

    #[test]
    fn exact_times_wrap_at_midnight_and_repeat() {
        let mut m = opened();
        let now = Instant::now();
        m.row = 2;
        m.draft = 0;
        m.poll(LEFT, false, now);
        assert_eq!(clock(m.draft), "23:59");
        m.poll(LEFT, false, now + Duration::from_millis(250));
        assert_eq!(m.draft, 1439);
        m.poll(LEFT, false, now + Duration::from_millis(400));
        assert_eq!(m.draft, 1438);
        m.poll(RIGHT, false, now + Duration::from_millis(420));
        m.row = 1;
        m.adjust(1);
        assert_eq!(clock(m.draft), "00:59");
        for min in 0..1440 {
            m.draft = min;
            m.adjust(-1);
            m.adjust(1);
            assert_eq!(m.draft, min);
        }
    }

    #[test]
    fn pending_commands_cannot_cross_loading_or_linger() {
        let mut m = opened();
        let now = Instant::now();
        m.confirm(now);
        assert_eq!(m.take(false, now), None);
        assert_eq!(m.take(true, now), None);
        m.confirm(now);
        assert_eq!(m.take(true, now + FRESH), None);
        m.confirm(now);
        m.poll(BACK, false, now);
        assert_eq!(m.take(true, now), None);
        assert!(!m.opened);
        assert!(m.poll(BACK, false, now));
        assert!(m.poll(0, false, now));
        assert!(!m.poll(0, false, now));
    }

    #[test]
    fn stick_drift_cannot_leave_input_suppressed() {
        let mut m = opened();
        let now = Instant::now();
        assert!(m.poll(BACK, false, now));
        assert!(m.poll(RIGHT, false, now + FRESH));
        assert!(!m.poll(RIGHT, false, now + FRESH));
    }

    #[test]
    fn settings_and_clock_menu_do_not_overlap() {
        let now = Instant::now();
        let mut m = Menu::default();
        assert!(!m.poll(OPEN, true, now));
        assert!(!m.opened);
        assert!(!m.poll(OPEN, false, now));
        m.poll(0, false, now);
        assert!(m.poll(OPEN, false, now));
        assert!(m.opened);
        assert!(m.poll(TOGGLE, false, now));
        assert!(!m.opened);
    }

    #[test]
    fn pause_and_resume_leave_the_time_draft_alone() {
        let mut m = opened();
        let now = Instant::now();
        m.row = 3;
        m.draft = 144;
        for paused in [false, true] {
            m.busy = false;
            m.paused = paused;
            m.confirm(now);
            assert_eq!(m.take(true, now), Some(Command::Pause(!paused)));
            assert_eq!(m.draft, 144);
        }
    }

    #[test]
    fn weather_never_releases_another_hold() {
        let now = Instant::now();
        let mut sky = Sky::Unavailable;
        assert!(!sky.update(now, 3, false, true));
        assert_eq!(sky, Sky::Scripted);
        assert!(!sky.update(now, -1, false, true));
        assert_eq!(sky, Sky::Natural);
        sky = Sky::Awaiting(now);
        assert!(!sky.update(now, 5, false, true));
        assert_eq!(sky, Sky::Sunny(5));
        for (forced, busy, ready) in [
            (7, false, true),
            (5, true, true),
            (5, false, false),
            (-1, false, true),
        ] {
            let mut s = Sky::Releasing(5, now);
            assert!(!s.update(now, forced, busy, ready));
        }
        sky = Sky::Releasing(5, now);
        assert!(!sky.update(now + FRESH, 5, false, true));
        sky = Sky::Releasing(5, now);
        assert!(sky.update(now, 5, false, true));
        assert!(!sky.update(now, 5, false, true));
    }

    #[test]
    fn panel_fits_the_text_grid() {
        let mut m = opened();
        for p in 0..PRESETS.len() {
            m.preset = p;
            for r in 0..ROWS {
                m.row = r;
                m.sky = Sky::Sunny(4);
                let panel = m.panel();
                for row in panel.rows {
                    let mut end = 0;
                    for (i, span) in row.spans.iter().enumerate() {
                        assert!(end <= span.column);
                        let scale = if row.band == Band::Head && i == 0 {
                            2
                        } else {
                            1
                        };
                        end = span.column + span.text.len() as u16 * scale;
                        assert!(end <= panel.columns);
                    }
                }
            }
        }
    }
}
