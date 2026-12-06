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

use super::{say, Cmd, Worker, LISTS};

/// How long a held worker waits for the first page before it starts anyway.
pub(super) const HOLD_MAX: Duration = Duration::from_secs(20);

/// A part to compile: its list, its id in the engine's store and its JSON.
struct Part {
    list: &'static str,
    id: String,
    json: String,
}

/// What waits, and what the engine is compiling.
#[derive(Default)]
pub(super) struct Compiles {
    held: bool,
    waiting: VecDeque<Part>,
    /// The part the engine has and has not answered for: (list, id).
    in_flight: Option<(&'static str, String)>,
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
        if self.in_flight.as_ref().is_some_and(|(_, part)| part == id) {
            self.in_flight = None;
        }
    }

    /// List `list` is no longer wanted as it was (a new version, switched off, refused): its
    /// waiting parts go, and its part in flight no longer holds the others back.
    pub(super) fn drop_list(&mut self, list: &str) {
        self.waiting.retain(|part| part.list != list);
        if self.in_flight.as_ref().is_some_and(|(l, _)| *l == list) {
            self.in_flight = None;
        }
    }

    /// The next part to give the engine, `(id, json)`: none while held or while one is in flight.
    pub(super) fn next(&mut self) -> Option<(String, String)> {
        if self.held || self.in_flight.is_some() {
            return None;
        }
        let part = self.waiting.pop_front()?;
        self.in_flight = Some((part.list, part.id.clone()));
        Some((part.id, part.json))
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
    /// `held_since`) it waits [`HOLD_MAX`] at most, then reports the page as shown.
    pub(super) fn next_command(
        &self,
        inbox: &Receiver<Cmd>,
        held_since: Option<Instant>,
    ) -> Option<Cmd> {
        let Some(since) = held_since.filter(|_| self.compiles.is_held()) else {
            return inbox.recv().ok();
        };
        let left = HOLD_MAX.saturating_sub(since.elapsed());
        match inbox.recv_timeout(left) {
            Ok(command) => Some(command),
            Err(RecvTimeoutError::Timeout) => {
                say("HELD:TIMEOUT");
                Some(Cmd::PageShown)
            }
            Err(RecvTimeoutError::Disconnected) => None,
        }
    }

    /// Fetches every list that is due.
    pub(super) fn fetch_due(&mut self) {
        for spec in &LISTS {
            self.fetch(spec, false);
        }
    }

    /// Gives the engine the next part to compile, when it is not busy with one.
    pub(super) fn pump(&mut self) {
        if let Some((id, json)) = self.compiles.next() {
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

    #[test]
    fn parts_go_one_at_a_time_each_after_the_last_was_answered() {
        let mut c = Compiles::default();
        queued(&mut c, "a", &["a-0", "a-1"]);
        assert_eq!(c.next().map(|p| p.0).as_deref(), Some("a-0"));
        assert!(c.next().is_none(), "a-0 is in flight");
        c.answered("a-1");
        assert!(
            c.next().is_none(),
            "an answer for another part frees nothing"
        );
        c.answered("a-0");
        assert_eq!(c.next().map(|p| p.0).as_deref(), Some("a-1"));
        c.answered("a-1");
        assert!(c.next().is_none());
    }

    #[test]
    fn a_held_queue_sends_nothing_until_released() {
        let mut c = Compiles::held();
        queued(&mut c, "a", &["a-0"]);
        assert!(c.next().is_none());
        c.release();
        assert_eq!(c.next(), Some(("a-0".into(), "[a-0]".into())));
    }

    #[test]
    fn a_dropped_list_leaves_the_queue_and_frees_it() {
        let mut c = Compiles::default();
        queued(&mut c, "a", &["a-0", "a-1"]);
        queued(&mut c, "b", &["b-0"]);
        assert_eq!(c.next().map(|p| p.0).as_deref(), Some("a-0"));
        c.drop_list("a");
        assert_eq!(c.next().map(|p| p.0).as_deref(), Some("b-0"));
        // A late answer for the dropped part frees nothing it should not.
        c.answered("a-0");
        assert!(c.next().is_none(), "b-0 is still in flight");
    }
}
