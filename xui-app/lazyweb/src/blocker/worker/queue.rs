//! The parts waiting to be compiled, handed to the engine one at a time.
//!
//! WebKit parses a rule list on webd's main run loop before it compiles it on a work queue
//! (`lists::PART_RULES` says why), so parts sent together would stop the run loop for as long as
//! all of them take. One part at a time, the next when the engine answered the last, lets the
//! page paint and answer between parts.
//!
//! The queue can also start held: a browser that has just opened compiles nothing until its first
//! page is on show (`Cmd::PageShown`), so a list fetched at start never delays the start page. A
//! first page that never finishes (it became a download, it was stopped, it hangs) holds it for
//! [`HOLD_MAX`] at most.

use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use super::{say, Cmd, ListSpec, Worker, LISTS};

/// How long a held worker waits for the first page before it starts anyway.
pub(super) const HOLD_MAX: Duration = Duration::from_secs(20);

/// How long the engine may take to answer for a part before it is sent again. A part compiles in
/// about a second; an answer that never comes went to a tab closed meanwhile, or there was no
/// engine to send the part to, and without a deadline every later part would wait for it.
pub(super) const ANSWER_MAX: Duration = Duration::from_secs(60);

/// A part to compile: its list, its id in the engine's store and its JSON.
struct Part {
    list: &'static str,
    id: String,
    json: String,
}

/// The part the engine has and has not answered for.
struct InFlight {
    part: Part,
    sent: Instant,
    /// False once its list was dropped: the engine is still parsing it, so it still holds the
    /// others back, but it is not sent again.
    wanted: bool,
}

/// What waits, and what the engine is compiling.
#[derive(Default)]
pub(super) struct Compiles {
    held: bool,
    waiting: VecDeque<Part>,
    in_flight: Option<InFlight>,
}

impl Compiles {
    /// A queue that sends nothing until [`Compiles::release`].
    pub(super) fn held() -> Compiles {
        Compiles {
            held: true,
            ..Compiles::default()
        }
    }

    pub(super) fn push(&mut self, list: &'static str, id: String, json: String) {
        self.waiting.push_back(Part { list, id, json });
    }

    /// Whether nothing may go yet.
    pub(super) fn is_held(&self) -> bool {
        self.held
    }

    /// The page is on show: what waits may go. Whether the queue was held until now.
    pub(super) fn release(&mut self) -> bool {
        std::mem::replace(&mut self.held, false)
    }

    /// The engine answered for part `id`.
    pub(super) fn answered(&mut self, id: &str) {
        if self.in_flight.as_ref().is_some_and(|f| f.part.id == id) {
            self.in_flight = None;
        }
    }

    /// List `list` is no longer wanted as it was (a new version, switched off, refused): its
    /// waiting parts go, and its part in flight is not sent again.
    pub(super) fn drop_list(&mut self, list: &str) {
        self.waiting.retain(|part| part.list != list);
        if let Some(f) = self.in_flight.as_mut().filter(|f| f.part.list == list) {
            f.wanted = false;
        }
    }

    /// The next part to give the engine, `(id, json)`: none while held or while one is in flight.
    pub(super) fn next(&mut self, now: Instant) -> Option<(String, String)> {
        if self.held || self.in_flight.is_some() {
            return None;
        }
        let part = self.waiting.pop_front()?;
        let sent = (part.id.clone(), part.json.clone());
        self.in_flight = Some(InFlight {
            part,
            sent: now,
            wanted: true,
        });
        Some(sent)
    }

    /// When the part in flight counts as unanswered.
    pub(super) fn answer_due(&self) -> Option<Instant> {
        self.in_flight.as_ref().map(|f| f.sent + ANSWER_MAX)
    }

    /// The part in flight went unanswered: one still wanted goes again, first. Its id.
    pub(super) fn unanswered(&mut self) -> Option<String> {
        let f = self.in_flight.take()?;
        let id = f.part.id.clone();
        if f.wanted {
            self.waiting.push_front(f.part);
        }
        Some(id)
    }
}

impl Worker {
    /// Compiles nothing, and fetches nothing at start, until the window's first page is on show
    /// ([`super::Cmd::PageShown`]): a list fetched as the browser opens must not hold up the start page.
    /// A stored list is still loaded at once (a lookup, not a compile).
    pub fn until_page_shown(mut self) -> Worker {
        self.compiles = Compiles::held();
        self
    }

    /// The next command from `inbox`, `None` once it is closed. While the queue is held (since
    /// `held_since`) it waits [`HOLD_MAX`] at most, then reports the page as shown; a part the
    /// engine leaves unanswered for [`ANSWER_MAX`] is sent again.
    pub(super) fn next_command(
        &mut self,
        inbox: &Receiver<Cmd>,
        held_since: Option<Instant>,
    ) -> Option<Cmd> {
        loop {
            let hold_end = held_since
                .filter(|_| self.compiles.is_held())
                .map(|since| since + HOLD_MAX);
            let Some(deadline) = hold_end.into_iter().chain(self.compiles.answer_due()).min()
            else {
                return inbox.recv().ok();
            };
            match inbox.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(command) => return Some(command),
                Err(RecvTimeoutError::Disconnected) => return None,
                Err(RecvTimeoutError::Timeout) => {}
            }
            if hold_end.is_some() {
                say("HELD:TIMEOUT");
                return Some(Cmd::PageShown);
            }
            if let Some(id) = self.compiles.unanswered() {
                say(&format!("COMPILE:UNANSWERED:{id}"));
            }
            self.pump();
        }
    }

    /// Fetches every list that is due.
    pub(super) fn fetch_due(&mut self) {
        for spec in &LISTS {
            self.fetch(spec, false);
        }
    }

    /// Fetches every list that is due, or once the page is on show while the queue is held: a
    /// fetch and its conversion take the CPU too.
    pub(super) fn fetch_when_free(&mut self) {
        if self.compiles.is_held() {
            self.fetch_on_show = true;
        } else {
            self.fetch_due();
        }
    }

    /// `spec` goes back to the version on disk (its parts `keep`): a version still being tried is
    /// given up, its waiting parts dropped and the ones it may have compiled forgotten.
    pub(super) fn abandon_trial(&mut self, spec: &ListSpec, keep: &[String]) {
        let Some(p) = self.pending.get(spec.id).filter(|p| p.candidate.is_some()) else {
            return;
        };
        let tried: Vec<String> = p
            .parts
            .iter()
            .filter(|part| !keep.contains(part))
            .cloned()
            .collect();
        self.compiles.drop_list(spec.id);
        for part in &tried {
            self.engine.blocking_forget(part);
        }
    }

    /// Gives the engine the next part to compile, when it is not busy with one.
    pub(super) fn pump(&mut self) {
        if let Some((id, json)) = self.compiles.next(Instant::now()) {
            say(&format!("COMPILE:{id}"));
            self.engine.blocking_compile(&id, &json);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queued(compiles: &mut Compiles, list: &'static str, ids: &[&str]) {
        for id in ids {
            compiles.push(list, (*id).to_owned(), format!("[{id}]"));
        }
    }

    fn next_id(c: &mut Compiles) -> Option<String> {
        c.next(Instant::now()).map(|p| p.0)
    }

    #[test]
    fn parts_go_one_at_a_time_each_after_the_last_was_answered() {
        let mut c = Compiles::default();
        queued(&mut c, "a", &["a-0", "a-1"]);
        assert_eq!(next_id(&mut c).as_deref(), Some("a-0"));
        assert!(next_id(&mut c).is_none(), "a-0 is in flight");
        c.answered("a-1");
        assert!(
            next_id(&mut c).is_none(),
            "an answer for another part frees nothing"
        );
        c.answered("a-0");
        assert_eq!(next_id(&mut c).as_deref(), Some("a-1"));
        c.answered("a-1");
        assert!(next_id(&mut c).is_none());
    }

    #[test]
    fn a_held_queue_sends_nothing_until_released() {
        let mut c = Compiles::held();
        queued(&mut c, "a", &["a-0"]);
        assert!(next_id(&mut c).is_none());
        assert!(c.answer_due().is_none(), "nothing to wait for");
        c.release();
        assert_eq!(c.next(Instant::now()), Some(("a-0".into(), "[a-0]".into())));
    }

    #[test]
    fn a_dropped_list_leaves_the_queue_but_its_part_in_flight_still_holds_it() {
        let mut c = Compiles::default();
        queued(&mut c, "a", &["a-0", "a-1"]);
        queued(&mut c, "b", &["b-0"]);
        assert_eq!(next_id(&mut c).as_deref(), Some("a-0"));
        c.drop_list("a");
        assert!(next_id(&mut c).is_none(), "the engine still parses a-0");
        c.answered("a-0");
        assert_eq!(next_id(&mut c).as_deref(), Some("b-0"), "a-1 is gone");
    }

    #[test]
    fn an_unanswered_part_goes_again_unless_its_list_was_dropped() {
        let mut c = Compiles::default();
        queued(&mut c, "a", &["a-0", "a-1"]);
        let sent = Instant::now();
        assert!(c.next(sent).is_some());
        assert_eq!(c.answer_due(), Some(sent + ANSWER_MAX));
        assert_eq!(c.unanswered().as_deref(), Some("a-0"));
        assert_eq!(next_id(&mut c).as_deref(), Some("a-0"), "sent again, first");
        c.drop_list("a");
        assert_eq!(c.unanswered().as_deref(), Some("a-0"));
        assert!(
            next_id(&mut c).is_none(),
            "a dropped part is not sent again"
        );
        assert!(c.unanswered().is_none());
    }
}
