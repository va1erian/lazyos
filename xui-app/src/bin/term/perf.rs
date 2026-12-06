//! The Terminal's own latency evidence, one serial line per submitted
//! command (never per keystroke, so measuring costs nothing on the path it
//! measures):
//!
//! * `TERM:PERF:echo n=<keys> p50_us=<..> max_us=<..>`: from sending a typed
//!   character to the pty to reading its echo back, for the command's keys;
//! * `TERM:PERF:cmd ms=<..> bytes=<..> paints=<..> paint_us=<..>`: from Enter
//!   to the shell's next prompt, the output bytes read meanwhile, and the
//!   frames painted for them with the time the painter spent;
//! * `TERM:PERF:glyph n=<painted> keys=<typed> lost=<..> p50_us=<..> p99_us=<..>
//!   max_us=<..>`: from the Terminal receiving a typed character to the end of
//!   the first paint after its echo was read from the pty, which is when the
//!   glyph is in the frame handed to the compositor. Unlike `echo` it includes
//!   the time the echo waits for the engine to parse the output ahead of it
//!   and for the paint. The line comes once every key of the command is
//!   painted or lost (or when the next command starts), so a key whose echo is
//!   still behind a flood at Enter is still timed. `lost` counts keys whose
//!   echo never came: echo comes back in the order keys were typed, so a key
//!   skipped by a later key's echo had none, and the echo of a key typed
//!   before Enter is queued by the time Enter is, so a key still waiting once
//!   the bytes queued at Enter are read had none either (past them, the same
//!   letters are the command's output, not echo).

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
    /// Characters typed for the command being timed.
    typed: usize,
    /// Keys of that command whose echo never came.
    lost: usize,
    /// Enter was sent: the glyph line is due once its keys are all resolved.
    closing: bool,
    /// After Enter, the bytes still to read that were queued when it was sent
    /// (`None`: not known), the last that can hold the keys' echo.
    budget: Option<usize>,
    /// Echo delays of this command's keys, in microseconds.
    echoes: Vec<u64>,
    /// When the running command was submitted, and its output so far.
    command: Option<u64>,
    bytes: usize,
}

/// The first byte of `ch`'s UTF-8 form: what its echo starts with.
fn first_byte(ch: char) -> u8 {
    let mut utf8 = [0u8; 4];
    ch.encode_utf8(&mut utf8).as_bytes()[0]
}

impl Perf {
    /// The bytes some waiting key's echo starts with.
    fn wanted(&self) -> [bool; 256] {
        let mut wanted = [false; 256];
        for &(ch, _) in &self.keys {
            wanted[usize::from(first_byte(ch))] = true;
        }
        wanted
    }

    /// Each typed character found in `data` is an echo: the next paint puts
    /// it on screen. Echo comes back in the order the keys were typed, so the
    /// keys ahead of the one matched never had theirs (`lost`). Program output
    /// that happens to hold a typed character would be taken for its echo: a
    /// measurement types characters the program does not print.
    fn arm_echoed(&mut self, data: &[u8], paint: &PaintClock) {
        if self.keys.is_empty() {
            return;
        }
        let mut wanted = self.wanted();
        for &byte in data {
            if !wanted[usize::from(byte)] {
                continue;
            }
            let Some(at) = self.keys.iter().position(|&(ch, _)| first_byte(ch) == byte) else {
                continue;
            };
            self.lost += at;
            self.keys.drain(..at);
            if let Some((_, sent)) = self.keys.pop_front() {
                paint.armed.borrow_mut().push(sent);
            }
            if self.keys.is_empty() {
                break;
            }
            wanted = self.wanted();
        }
    }

    /// Report the key to glyph delays of the command typed, once each of its
    /// keys is painted or lost; `force` (the next command starts) counts what
    /// still waits for its echo as lost, and leaves untimed what was echoed
    /// but not yet painted. Keys past [`MAX_TRACKED_KEYS`] are in `keys=`
    /// only, so `n + lost` may be less.
    fn report_glyphs(&mut self, paint: &PaintClock, force: bool) {
        let echoed = self.keys.is_empty() || self.budget == Some(0);
        let resolved = echoed && paint.armed.borrow().is_empty();
        if !self.closing || !(resolved || force) {
            return;
        }
        self.lost += self.keys.len();
        self.keys.clear();
        paint.armed.borrow_mut().clear();
        let mut glyphs = paint.glyphs.borrow_mut();
        glyphs.sort_unstable();
        let at = |per_mille: usize| {
            let last = glyphs.len().saturating_sub(1);
            glyphs
                .get((glyphs.len() * per_mille / 1000).min(last))
                .copied()
                .unwrap_or(0)
        };
        trace::line!(
            Channel::Term,
            "PERF:glyph n={} keys={} lost={} p50_us={} p99_us={} max_us={}",
            glyphs.len(),
            self.typed,
            self.lost,
            at(500),
            at(990),
            glyphs.last().copied().unwrap_or(0)
        );
        glyphs.clear();
        (self.typed, self.lost, self.closing, self.budget) = (0, 0, false, None);
    }

    /// A typed character went to the pty.
    pub fn sent_key(&mut self, ch: char, paint: &PaintClock) {
        self.report_glyphs(paint, true);
        let now = monotonic_ns();
        self.echo_pending.get_or_insert(now);
        self.typed += 1;
        if self.keys.len() < MAX_TRACKED_KEYS {
            self.keys.push_back((ch, now));
        }
    }

    /// Enter went to the pty, with `queued` bytes then waiting to be read
    /// (`None`: not known): report the echoes and start timing the command.
    /// The keys still waiting for their echo or paint stay timed.
    pub fn submitted(&mut self, paint: &PaintClock, queued: Option<usize>) {
        self.report_glyphs(paint, true);
        self.closing = self.typed > 0;
        self.budget = queued;
        self.report_glyphs(paint, false);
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
        paint.take();
        self.command = Some(monotonic_ns());
        self.bytes = 0;
    }

    /// `bytes` were read from the pty; `at_prompt` when the shell's prompt
    /// is now on the cursor row.
    pub fn read(&mut self, data: &[u8], at_prompt: bool, paint: &PaintClock) {
        let bytes = data.len();
        let now = monotonic_ns();
        let echo_part = match self.budget {
            Some(left) if self.closing => &data[..data.len().min(left)],
            _ => data,
        };
        self.arm_echoed(echo_part, paint);
        if self.closing {
            self.budget = self.budget.map(|left| left.saturating_sub(data.len()));
        }
        self.report_glyphs(paint, false);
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

    fn typed(perf: &mut Perf, paint: &PaintClock, text: &str) {
        for ch in text.chars() {
            perf.sent_key(ch, paint);
        }
    }

    #[test]
    fn echoed_keys_are_timed_to_the_next_paint() {
        let (mut perf, paint) = (Perf::default(), PaintClock::default());
        typed(&mut perf, &paint, "abq");
        // Flood bytes around the echoes of a and b; q's has not come yet.
        perf.read(b"y\nay\nb", false, &paint);
        assert_eq!(paint.armed.borrow().len(), 2);
        assert_eq!(perf.keys.len(), 1, "q is still waiting");
        assert!(paint.glyphs.borrow().is_empty(), "not painted yet");
        paint.time(|| ());
        assert!(paint.armed.borrow().is_empty());
        assert_eq!(paint.glyphs.borrow().len(), 2);
        assert_eq!(perf.lost, 0);
    }

    #[test]
    fn a_skipped_echo_is_lost_not_matched_to_a_later_key() {
        let (mut perf, paint) = (Perf::default(), PaintClock::default());
        // The first h's echo is dropped; the second h's must not be timed
        // from the first h (that read as a seconds-long stall).
        typed(&mut perf, &paint, "hah");
        perf.read(b"ah", false, &paint);
        assert_eq!(perf.lost, 1, "the first h");
        assert!(perf.keys.is_empty());
        assert_eq!(paint.armed.borrow().len(), 2);
    }

    #[test]
    fn keys_echoed_after_enter_are_still_timed() {
        let (mut perf, paint) = (Perf::default(), PaintClock::default());
        typed(&mut perf, &paint, "ab");
        perf.read(b"a", false, &paint);
        paint.time(|| ());
        perf.submitted(&paint, None);
        assert!(perf.closing, "b is behind the flood: no line yet");
        perf.read(b"yyyb", false, &paint);
        assert!(perf.closing, "b is read, not yet painted");
        paint.time(|| ());
        perf.read(b"\r\n", false, &paint);
        assert!(!perf.closing, "reported");
        assert_eq!((perf.typed, perf.lost), (0, 0));
        assert!(paint.glyphs.borrow().is_empty(), "reported and cleared");
    }

    #[test]
    fn output_after_the_bytes_queued_at_enter_is_not_echo() {
        let (mut perf, paint) = (Perf::default(), PaintClock::default());
        typed(&mut perf, &paint, "abc");
        // a and b are echoed; c's echo was dropped. At Enter, 4 bytes wait:
        // flood, then Enter's echo.
        perf.read(b"ab", false, &paint);
        paint.time(|| ());
        perf.submitted(&paint, Some(4));
        perf.read(b"yy\r\n", false, &paint);
        assert!(!perf.closing, "c had no echo in what was queued: reported");
        assert!(paint.armed.borrow().is_empty());
        // The command's output, `abc`, is not c's echo.
        perf.read(b"abc\r\n", false, &paint);
        assert!(paint.armed.borrow().is_empty());
    }

    #[test]
    fn an_echo_inside_the_bytes_queued_at_enter_is_timed() {
        let (mut perf, paint) = (Perf::default(), PaintClock::default());
        typed(&mut perf, &paint, "ab");
        perf.submitted(&paint, Some(6));
        perf.read(b"yyab\r\nab", false, &paint);
        assert_eq!(paint.armed.borrow().len(), 2, "the echoes, not the output");
        paint.time(|| ());
        perf.read(b"$ ", false, &paint);
        assert!(!perf.closing);
        assert_eq!(perf.lost, 0);
    }

    #[test]
    fn the_next_command_counts_what_never_came_as_lost() {
        let (mut perf, paint) = (Perf::default(), PaintClock::default());
        typed(&mut perf, &paint, "ab");
        perf.read(b"a", false, &paint);
        perf.submitted(&paint, None);
        assert!(perf.closing);
        perf.sent_key('c', &paint);
        assert!(!perf.closing, "forced out by the next command");
        assert_eq!((perf.typed, perf.keys.len()), (1, 1));
    }

    #[test]
    fn a_read_without_the_typed_character_arms_nothing() {
        let (mut perf, paint) = (Perf::default(), PaintClock::default());
        perf.sent_key('x', &paint);
        perf.read(b"y\ny\n", false, &paint);
        assert!(paint.armed.borrow().is_empty());
    }
}
