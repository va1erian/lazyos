//! How much the service thread copies into the clients' slots, told once a second while it copies
//! (`Note::Copies`, printed as `WEBD:NOTE:COPY ...`): whole frames it wrote itself, the bytes and the
//! time of those writes and of deltas' rectangles, and whole frames WebKit's thread had already
//! written straight into a lent slot (`canvas`), which cost the service nothing.

use std::time::Instant;

use super::Note;

/// Counters since the last report.
#[derive(Debug, Default)]
pub(super) struct CopyMeter {
    since_ms: Option<u64>,
    frames: u64,
    lent: u64,
    deltas: u64,
    bytes: u64,
    us: u64,
}

impl CopyMeter {
    /// A write of `bytes` that started at `start`; `whole` for a whole frame.
    pub(super) fn copied(&mut self, whole: bool, bytes: usize, start: Instant) {
        self.us += start.elapsed().as_micros() as u64;
        self.bytes += bytes as u64;
        if whole {
            self.frames += 1;
        } else {
            self.deltas += 1;
        }
    }

    /// A whole frame sent from a lent slot.
    pub(super) fn lent(&mut self) {
        self.lent += 1;
    }

    /// The report, once a second of the pump's clock, when anything was sent.
    pub(super) fn due(&mut self, now_ms: u64) -> Option<Note> {
        let since = *self.since_ms.get_or_insert(now_ms);
        if now_ms.saturating_sub(since) < 1000 {
            return None;
        }
        let quiet = self.frames + self.lent + self.deltas == 0;
        let note = Note::Copies {
            frames: self.frames,
            lent: self.lent,
            deltas: self.deltas,
            bytes: self.bytes,
            us: self.us,
        };
        *self = CopyMeter {
            since_ms: Some(now_ms),
            ..CopyMeter::default()
        };
        (!quiet).then_some(note)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_with_copies_is_reported_once_and_a_quiet_one_not_at_all() {
        let mut meter = CopyMeter::default();
        assert_eq!(meter.due(0), None);
        meter.copied(true, 400, Instant::now());
        meter.copied(false, 16, Instant::now());
        meter.lent();
        assert_eq!(meter.due(999), None);
        let Some(Note::Copies {
            frames,
            lent,
            deltas,
            bytes,
            ..
        }) = meter.due(1000)
        else {
            panic!("a report is due");
        };
        assert_eq!((frames, lent, deltas, bytes), (1, 1, 1, 416));
        assert_eq!(meter.due(2500), None, "nothing copied since");
    }
}
