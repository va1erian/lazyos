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

use super::{lists, say, Cmd, ListSpec, Worker, LISTS};

/// How long a held worker waits for the first page before it starts anyway.
pub(super) const HOLD_MAX: Duration = Duration::from_secs(20);

/// How long the engine may take to answer for a part before it is sent again. A part compiles in
/// about a second; an answer that never comes went to a tab closed meanwhile, or there was no
/// engine to send the part to, and without a deadline every later part would wait for it.
pub(super) const ANSWER_MAX: Duration = Duration::from_secs(60);

/// How many times a part goes unanswered before its list is given up: an engine that refuses a
/// part without a word (webd's size limit) must not have it sent again for ever.
pub(super) const TRIES_MAX: u32 = 3;

/// How long a dropped part may still hold the others back. The engine parses a part as it takes
/// it, so it is done with it by then; and a part forgotten meanwhile is never answered (webd drops
/// the answer for a list forgotten while it compiled).
pub(super) const DROPPED_GRACE: Duration = Duration::from_secs(3);

/// A part to compile: its list, its id in the engine's store and its JSON.
struct Part {
    list: &'static str,
    id: String,
    json: String,
    /// How many times it was sent and went unanswered.
    unanswered: u32,
}

/// The part the engine has and has not answered for.
struct InFlight {
    part: Part,
    /// When it counts as unanswered.
    due: Instant,
    /// False once its list was dropped: it is not sent again.
    wanted: bool,
}

/// A part in flight that went unanswered.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Unanswered {
    pub list: &'static str,
    pub id: String,
    /// It went unanswered [`TRIES_MAX`] times: its list is given up.
    pub given_up: bool,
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
        self.waiting.push_back(Part {
            list,
            id,
            json,
            unanswered: 0,
        });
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
    /// waiting parts go, and its part in flight is not sent again and holds the others back for
    /// [`DROPPED_GRACE`] at most.
    pub(super) fn drop_list(&mut self, list: &str) {
        self.waiting.retain(|part| part.list != list);
        if let Some(f) = self.in_flight.as_mut().filter(|f| f.part.list == list) {
            f.wanted = false;
            f.due = f.due.min(Instant::now() + DROPPED_GRACE);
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
            due: now + ANSWER_MAX,
            wanted: true,
        });
        Some(sent)
    }

    /// When the part in flight counts as unanswered.
    pub(super) fn answer_due(&self) -> Option<Instant> {
        self.in_flight.as_ref().map(|f| f.due)
    }

    /// The part in flight went unanswered: one still wanted goes again, first, unless it went
    /// unanswered [`TRIES_MAX`] times.
    pub(super) fn unanswered(&mut self) -> Option<Unanswered> {
        let InFlight {
            mut part, wanted, ..
        } = self.in_flight.take()?;
        part.unanswered += 1;
        let given_up = wanted && part.unanswered >= TRIES_MAX;
        let lost = Unanswered {
            list: part.list,
            id: part.id.clone(),
            given_up,
        };
        if wanted && !given_up {
            self.waiting.push_front(part);
        }
        Some(lost)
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
            if let Some(lost) = self.compiles.unanswered() {
                say(&format!("COMPILE:UNANSWERED:{}", lost.id));
                if lost.given_up {
                    self.give_up(lost.list);
                }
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

    /// Whether the version on disk (its parts `parts`) is already being compiled: activating it
    /// again would start over from its first part.
    pub(super) fn compiling(&self, spec: &ListSpec, parts: &[String]) -> bool {
        self.pending
            .get(spec.id)
            .is_some_and(|p| p.candidate.is_none() && !p.loading && p.parts == parts)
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

    /// The engine never answered for a part of `list`: the list (or the version being tried) fails.
    fn give_up(&mut self, list: &str) {
        let Some(spec) = lists::spec(list) else {
            return;
        };
        let (parts, trial) = self
            .pending
            .get(spec.id)
            .map(|p| (p.parts.clone(), p.candidate.is_some()))
            .unwrap_or_default();
        if !trial {
            // A compile held for a view that was not live runs when it comes back: what it attaches
            // must not block for a list that says it failed.
            for part in &parts {
                self.engine.blocking_forget(part);
            }
        }
        self.refuse(spec, &parts, "the engine did not answer", trial);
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
        let lost = |given_up| {
            Some(Unanswered {
                list: "a",
                id: "a-0".into(),
                given_up,
            })
        };
        assert_eq!(c.unanswered(), lost(false));
        assert_eq!(next_id(&mut c).as_deref(), Some("a-0"), "sent again, first");
        c.drop_list("a");
        assert!(c.answer_due().unwrap() <= Instant::now() + DROPPED_GRACE);
        assert_eq!(c.unanswered(), lost(false));
        assert!(
            next_id(&mut c).is_none(),
            "a dropped part is not sent again"
        );
        assert!(c.unanswered().is_none());
    }

    #[test]
    fn a_part_never_answered_gives_its_list_up() {
        let mut c = Compiles::default();
        queued(&mut c, "a", &["a-0", "a-1"]);
        for _ in 1..TRIES_MAX {
            assert_eq!(next_id(&mut c).as_deref(), Some("a-0"));
            assert!(!c.unanswered().unwrap().given_up);
        }
        assert_eq!(next_id(&mut c).as_deref(), Some("a-0"));
        assert!(c.unanswered().unwrap().given_up);
        assert_eq!(
            next_id(&mut c).as_deref(),
            Some("a-1"),
            "the worker drops the rest"
        );
    }
}
