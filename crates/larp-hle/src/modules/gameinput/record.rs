//! Input recording, `LARP_INPUT_RECORD=<path>`: what the host gives (pad
//! slot 0, the keys held, raw mouse motion, wheel, buttons and capture)
//! written as a `LARP_INPUT_SCRIPT` ([`super::script`]) that plays it back,
//! for runs that repeat one played route. Keys and mouse are taken where they
//! enter larp (the source's keys; `WM_INPUT`), ahead of every mapping, so the
//! replay goes through the same mapping as the play did. Times are `c<seconds>` from the control anchor
//! ([`super::script::anchor`]): the moment the game's own control gate opens
//! (apps/larp `route.rs`, `LARP_ROUTE=watch` or any route). Loading and
//! cutscenes take a different time on each run; the anchor is the same
//! moment of play on all of them. Nothing is written before it.
//!
//! At the anchor the whole state is written, then each change as it is
//! polled (every 8 ms): pad buttons as `down`/`up`, a stick as `stick` when
//! either axis moved by [`STICK_STEP`] or came to rest, a trigger as
//! `trigger` likewise; keys as `key down`/`key up`; the motion and wheel of
//! the poll as one `mouse`/`wheel` step; the mouse buttons and capture when
//! they change. The file is flushed twice a second, so a crash loses
//! at most the last half second.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use super::{KeyState, PadState, Source, mouse};

/// The least change of a stick axis or trigger that is written: about one
/// 8-bit step, finer than any pad's own noise floor after its dead zone.
const STICK_STEP: f32 = 0.004;

const FLUSH: Duration = Duration::from_millis(500);

/// The lines that take `from` to `to` at `at` seconds after the anchor.
fn changes(from: &PadState, to: &PadState, at: f64) -> Vec<String> {
    let mut lines = Vec::new();
    let t = format!("c{at:.3}");
    for &(name, bit) in super::script::BUTTONS.iter() {
        let (was, is) = (from.buttons & bit != 0, to.buttons & bit != 0);
        if was != is {
            lines.push(format!("{t} {} {name}", if is { "down" } else { "up" }));
        }
    }
    let moved = |a: f32, b: f32| (a - b).abs() >= STICK_STEP || (b == 0.0 && a != 0.0);
    let clamp = |v: f32, low: f32| v.clamp(low, 1.0);
    for (side, (fx, fy), (tx, ty)) in [
        ("l", (from.left_x, from.left_y), (to.left_x, to.left_y)),
        ("r", (from.right_x, from.right_y), (to.right_x, to.right_y)),
    ] {
        if moved(fx, tx) || moved(fy, ty) {
            lines.push(format!("{t} stick {side} {:.4} {:.4}", clamp(tx, -1.0), clamp(ty, -1.0)));
        }
    }
    for (side, f, to) in [("l", from.left_trigger, to.left_trigger), ("r", from.right_trigger, to.right_trigger)] {
        if moved(f, to) {
            lines.push(format!("{t} trigger {side} {:.4}", clamp(to, 0.0)));
        }
    }
    lines
}

/// The lines that take the keys held from `from` to `to` (by virtual key).
fn key_changes(from: &[KeyState], to: &[KeyState], at: f64) -> Vec<String> {
    let t = format!("c{at:.3}");
    let mut lines = Vec::new();
    for k in from {
        if !to.iter().any(|n| n.virtual_key == k.virtual_key) {
            lines.push(format!("{t} key up {}", k.virtual_key));
        }
    }
    for k in to {
        if !from.iter().any(|o| o.virtual_key == k.virtual_key) {
            lines.push(format!(
                "{t} key down {} {} {} {}",
                k.virtual_key,
                k.scan_code,
                k.code_point,
                u8::from(k.dead_key)
            ));
        }
    }
    lines
}

/// The host's input, slot 0's pad written down from the anchor on.
struct Recorder {
    host: Box<dyn Source>,
    out: BufWriter<File>,
    path: PathBuf,
    /// The last state written (rest until the anchor).
    written: PadState,
    /// Slot 0's pad, as last polled.
    pad: PadState,
    keys: Vec<KeyState>,
    mouse_buttons: u32,
    /// The capture state written (none before the anchor).
    captured: Option<bool>,
    lines: u64,
    flushed: Instant,
}

impl Recorder {
    /// Once a poll, after its pads: the changes since the last.
    fn note(&mut self, keys: &[KeyState]) {
        let (dx, dy, wheel, buttons) = mouse::take_recorded();
        let Some(anchor) = super::script::anchor() else { return };
        let now = Instant::now();
        let at = now.saturating_duration_since(anchor).as_secs_f64();
        let t = format!("c{at:.3}");
        let mut lines = changes(&self.written, &self.pad, at);
        self.written = self.pad;
        let captured = mouse::mouse_captured();
        if self.captured != Some(captured) {
            lines.push(format!("{t} capture {}", u8::from(captured)));
            self.captured = Some(captured);
        }
        if buttons != self.mouse_buttons {
            lines.push(format!("{t} mbuttons {buttons}"));
            self.mouse_buttons = buttons;
        }
        lines.extend(key_changes(&self.keys, keys, at));
        self.keys = keys.to_vec();
        if dx != 0 || dy != 0 {
            lines.push(format!("{t} mouse {dx} {dy}"));
        }
        if wheel != 0 {
            lines.push(format!("{t} wheel {wheel}"));
        }
        if !lines.is_empty() {
            // the frame each line came in, for a replay locked to the game's frames (`cf<frames>`)
            let frames = super::script::anchor_frames().unwrap_or(0);
            for line in &lines {
                let _ = writeln!(self.out, "{line} # cf{frames}");
            }
            self.lines += lines.len() as u64;
        }
        if now.duration_since(self.flushed) >= FLUSH {
            if let Err(e) = self.out.flush() {
                tracing::warn!(path = %self.path.display(), "input record: write failed: {e}");
            }
            self.flushed = now;
        }
    }
}

impl Source for Recorder {
    fn pad(&mut self, slot: usize) -> Option<PadState> {
        let pad = self.host.pad(slot);
        if slot == 0 {
            self.pad = pad.unwrap_or_default();
        }
        pad
    }
    fn keys(&mut self) -> Vec<super::KeyState> {
        let keys = self.host.keys();
        self.note(&keys);
        keys
    }
    fn rumbler(&self) -> super::Rumbler {
        self.host.rumbler()
    }
}

/// The host's input, recorded to the file `LARP_INPUT_RECORD` names; the
/// host's alone when it is unset or the file cannot be made.
pub(super) fn wrap(host: Box<dyn Source>) -> Box<dyn Source> {
    let Some(path) = std::env::var_os("LARP_INPUT_RECORD").filter(|p| !p.is_empty()).map(PathBuf::from) else {
        return host;
    };
    match File::create(&path) {
        Ok(f) => {
            let mut out = BufWriter::new(f);
            let _ = writeln!(
                out,
                "# larp input recording: pad slot 0, keys, mouse; seconds from the control anchor (c<seconds>)"
            );
            tracing::info!(path = %path.display(), "input record: pad slot 0, keys and mouse from the control anchor on");
            mouse::set_recording(true);
            Box::new(Recorder {
                host,
                out,
                path,
                written: PadState::default(),
                pad: PadState::default(),
                keys: Vec::new(),
                mouse_buttons: 0,
                captured: None,
                lines: 0,
                flushed: Instant::now(),
            })
        }
        Err(e) => {
            tracing::warn!(path = %path.display(), "input record: off, the file cannot be made: {e}");
            host
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{A, PadState, RIGHT_SHOULDER};
    use super::changes;

    #[test]
    fn buttons_sticks_and_triggers_become_script_steps() {
        let rest = PadState::default();
        let held = PadState { buttons: A | RIGHT_SHOULDER, left_x: 0.5, left_y: -1.0, right_trigger: 0.25, ..rest };
        let lines = changes(&rest, &held, 1.5);
        assert_eq!(
            lines,
            [
                "c1.500 down A",
                "c1.500 down RIGHT_SHOULDER",
                "c1.500 stick l 0.5000 -1.0000",
                "c1.500 trigger r 0.2500",
            ]
        );
        // Back to rest: ups, and the stick and trigger at 0 (which hand them back).
        let back = changes(&held, &rest, 2.0);
        assert_eq!(back, ["c2.000 up A", "c2.000 up RIGHT_SHOULDER", "c2.000 stick l 0.0000 0.0000", "c2.000 trigger r 0.0000"]);
    }

    #[test]
    fn keys_are_written_down_and_up_and_read_back() {
        use super::super::KeyState;
        use super::key_changes;
        let w = KeyState { scan_code: 17, code_point: 119, virtual_key: 87, dead_key: false };
        let shift = KeyState { scan_code: 42, code_point: 0, virtual_key: 16, dead_key: false };
        let down = key_changes(&[], &[w, shift], 0.5);
        assert_eq!(down, ["c0.500 key down 87 17 119 0", "c0.500 key down 16 42 0 0"]);
        let up = key_changes(&[w, shift], &[shift], 0.75);
        assert_eq!(up, ["c0.750 key up 87"]);
        let text = [down, up].concat().join("\n");
        assert_eq!(super::super::script::parse_for_tests(&text), Ok(3));
    }

    #[test]
    fn noise_below_a_step_is_not_written() {
        let a = PadState { left_x: 0.300, ..PadState::default() };
        let b = PadState { left_x: 0.302, ..a };
        assert!(changes(&a, &b, 0.0).is_empty());
    }

    #[test]
    fn what_is_written_reads_back_as_a_script() {
        let rest = PadState::default();
        let held = PadState { buttons: A, right_x: -0.75, right_y: 0.1, left_trigger: 1.0, ..rest };
        let text = changes(&rest, &held, 0.25).join("\n");
        let steps = super::super::script::parse_for_tests(&text).expect("a script");
        assert_eq!(steps, 3);
    }
}
