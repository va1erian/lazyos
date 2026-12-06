//! The Terminal's own latency evidence, one serial line per submitted
//! command (never per keystroke, so measuring costs nothing on the path it
//! measures):
//!
//! * `TERM:PERF:echo n=<keys> p50_us=<..> max_us=<..>`: from sending a typed
//!   character to the pty to reading its echo back, for the command's keys;
//! * `TERM:PERF:cmd ms=<..> bytes=<..> paints=<..> paint_us=<..>`: from Enter
//!   to the shell's next prompt, the output bytes read meanwhile, and the
//!   frames painted for them with the time the painter spent;
//! * `TERM:PERF:glyph n=<keys> p50_us=<..> p99_us=<..> max_us=<..>`: from the
//!   Terminal receiving a typed character to the end of the first paint after
//!   its echo was read from the pty, which is when the glyph is in the frame
//!   handed to the compositor. Unlike `echo` it includes the time the echo
//!   waits for the engine to parse the output ahead of it and for the paint.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use xui_app::trace::{self, Channel};

use xui_app::sys::monotonic_ns;

/// The most typed characters waiting for their echo that are timed.
const MAX_TRACKED_KEYS: usize = 64;

/// Painter time, shared with the paint closure.
#[derive(Default)]
pub struct PaintClock {
    paints: Cell<u64>,
    nanos: Cell<u64>,
    /// Typed characters whose echo is in the engine, waiting for a paint:
    /// when each was received.
    armed: RefCell<Vec<u64>>,
    /// Key to glyph delays of this command's keys, in microseconds.
    glyphs: RefCell<Vec<u64>>,
}

impl PaintClock {
    /// Run one paint and book its duration.
    pub fn time<R>(&self, paint: impl FnOnce() -> R) -> R {
        let start = monotonic_ns();
        let out = paint();
        let end = monotonic_ns();
        self.paints.set(self.paints.get() + 1);
        self.nanos.set(self.nanos.get() + end.saturating_sub(start));
        let mut armed = self.armed.borrow_mut();
        if !armed.is_empty() {
            let mut glyphs = self.glyphs.borrow_mut();
            glyphs.extend(armed.drain(..).map(|at| end.saturating_sub(at) / 1000));
        }
        out
    }

    fn take(&self) -> (u64, u64) {
        (self.paints.replace(0), self.nanos.replace(0))
    }
}

#[derive(Default)]
pub struct Perf {
    /// When the oldest character not yet echoed was sent.
    echo_pending: Option<u64>,
    /// The typed characters whose echo has not been read, oldest first, with
    /// when each was received (bounded: a paste is not tracked past it).
    keys: VecDeque<(char, u64)>,
    /// Characters typed since the last command was submitted.
    typed: usize,
    /// Echo delays of this command's keys, in microseconds.
    echoes: Vec<u64>,
    /// When the running command was submitted, and its output so far.
    command: Option<u64>,
    bytes: usize,
}

impl Perf {
    /// Each typed character found in `data` is echoed (the oldest key with
    /// that character takes it): the next paint puts it on screen. A key whose
    /// echo never comes (a flooded pty has no room for it) just stays
    /// unmatched, so the keys of other characters are timed regardless.
    fn arm_echoed(&mut self, data: &[u8], paint: &PaintClock) {
        if self.keys.is_empty() {
            return;
        }
        let first_byte = |ch: char| {
            let mut utf8 = [0u8; 4];
            ch.encode_utf8(&mut utf8).as_bytes()[0]
        };
        let mut wanted = [false; 256];
        for &(ch, _) in &self.keys {
            wanted[usize::from(first_byte(ch))] = true;
        }
        for &byte in data {
            if !wanted[usize::from(byte)] {
                continue;
            }
            if let Some(at) = self.keys.iter().position(|&(ch, _)| first_byte(ch) == byte) {
                let (_, sent) = self.keys.remove(at).unwrap_or_default();
                paint.armed.borrow_mut().push(sent);
                wanted[usize::from(byte)] = self.keys.iter().any(|&(ch, _)| first_byte(ch) == byte);
                if self.keys.is_empty() {
                    break;
                }
            }
        }
    }

    /// Report the key to glyph delays of the command just typed.
    fn report_glyphs(&mut self, paint: &PaintClock) {
        let sent = std::mem::take(&mut self.typed);
        let mut glyphs = paint.glyphs.borrow_mut();
        if glyphs.is_empty() {
            return;
        }
        glyphs.sort_unstable();
        let at = |per_mille: usize| glyphs[(glyphs.len() * per_mille / 1000).min(glyphs.len() - 1)];
        trace::line!(
            Channel::Term,
            "PERF:glyph n={} keys={sent} p50_us={} p99_us={} max_us={}",
            glyphs.len(),
            at(500),
            at(990),
            glyphs[glyphs.len() - 1]
        );
        glyphs.clear();
    }

    /// A typed character went to the pty.
    pub fn sent_key(&mut self, ch: char) {
        let now = monotonic_ns();
        self.echo_pending.get_or_insert(now);
        self.typed += 1;
        if self.keys.len() < MAX_TRACKED_KEYS {
            self.keys.push_back((ch, now));
        }
    }

    /// Enter went to the pty: report the echoes and start timing the command.
    pub fn submitted(&mut self, paint: &PaintClock) {
        self.report_glyphs(paint);
        if !self.echoes.is_empty() {
            self.echoes.sort_unstable();
            let p50 = self.echoes[self.echoes.len() / 2];
            let max = self.echoes[self.echoes.len() - 1];
            trace::line!(
                Channel::Term,
                "PERF:echo n={} p50_us={p50} max_us={max}",
                self.echoes.len()
            );
            self.echoes.clear();
        }
        self.echo_pending = None;
        self.keys.clear();
        paint.armed.borrow_mut().clear();
        paint.take();
        self.command = Some(monotonic_ns());
        self.bytes = 0;
    }

    /// `bytes` were read from the pty; `at_prompt` when the shell's prompt
    /// is now on the cursor row.
    pub fn read(&mut self, data: &[u8], at_prompt: bool, paint: &PaintClock) {
        let bytes = data.len();
        let now = monotonic_ns();
        self.arm_echoed(data, paint);
        if let Some(sent) = self.echo_pending.take() {
            self.echoes.push(now.saturating_sub(sent) / 1000);
        }
        self.bytes += bytes;
        if let (true, Some(start)) = (at_prompt, self.command) {
            let (paints, nanos) = paint.take();
            trace::line!(
                Channel::Term,
                "PERF:cmd ms={} bytes={} paints={paints} paint_us={}",
                now.saturating_sub(start) / 1_000_000,
                self.bytes,
                nanos / 1000
            );
            self.command = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn echoed_keys_are_timed_to_the_next_paint_in_any_order() {
        let (mut perf, paint) = (Perf::default(), PaintClock::default());
        perf.sent_key('a');
        perf.sent_key('b');
        perf.sent_key('q');
        // Flood bytes, then the echoes of b and a; q's echo never comes.
        perf.read(b"y\ny\nba", false, &paint);
        assert_eq!(paint.armed.borrow().len(), 2);
        assert_eq!(perf.keys.len(), 1, "q is still waiting");
        assert!(paint.glyphs.borrow().is_empty(), "not painted yet");
        paint.time(|| ());
        assert!(paint.armed.borrow().is_empty());
        assert_eq!(paint.glyphs.borrow().len(), 2);
    }

    #[test]
    fn a_read_without_the_typed_character_arms_nothing() {
        let (mut perf, paint) = (Perf::default(), PaintClock::default());
        perf.sent_key('x');
        perf.read(b"y\ny\n", false, &paint);
        assert!(paint.armed.borrow().is_empty());
    }
}
