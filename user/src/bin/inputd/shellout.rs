//! Getting events to the compositor without losing any.
//!
//! The compositor's channel holds 64 messages; a compositor stalled for a
//! moment fills it with pointer moves. What does not fit waits in the shell's
//! [`ShellOutbox`] (`inputmap::shellbox`: moves merge, edges and notices keep
//! their order) and goes out on the next pass of the service loop, which
//! wakes every `BACKLOG_TICKS` while anything waits. Only a compositor that
//! stays stalled past `SHELL_CAPACITY` waiting events loses any, and then
//! explicitly: `INPUTD:DROP target=shell lost=1 ...` at the first loss and
//! `INPUTD:DROP target=shell lost=<n> peak=<n> drained` once it drains. A
//! backlog that drained after reaching `REPORT_PEAK` events is reported as
//! `INPUTD:BACKLOG target=shell peak=<n>`.

use alloc::vec::Vec;
use user::trace;

use inputmap::outbox::Sent;
use inputmap::shellbox::{Kind, ShellOutbox, ShellPushed, SHELL_CAPACITY};
use user::messenger::input::{self as api, shell_wire};
use user::messenger::{errno, Endpoint, Error};

use super::hub::{Encoded, Hub};

/// Backlog peaks at or above this are worth a line once they drain.
const REPORT_PEAK: usize = 64;

/// One waiting shell event: its method and encoded body.
pub(super) type ShellBacklog = ShellOutbox<(u32, Vec<u8>)>;

impl Hub {
    /// Send a shell event that keeps its place in order (an activity note
    /// merges with one still waiting).
    pub(super) fn shell_event(&mut self, method: u32, body: Encoded) {
        let kind = if method == shell_wire::METHOD_KEYACTIVITY {
            Kind::Note
        } else {
            Kind::Ordered
        };
        self.shell_send(kind, method, body);
    }

    /// Send a shell event of `kind` behind whatever is waiting; what does not
    /// fit waits for the next pass.
    pub(super) fn shell_send(&mut self, kind: Kind, method: u32, body: Encoded) {
        let Ok(body) = body else { return };
        if self.flush_shell() == Sent::Gone {
            return;
        }
        let Some(shell) = self.shell.as_mut() else {
            return;
        };
        if shell.outbox.is_empty() {
            match transmit(shell.events, method, &body) {
                Sent::Ok => return,
                Sent::Gone => {
                    self.shell_lost();
                    return;
                }
                Sent::Full => {}
            }
        }
        // The first loss of an episode only: the rest are counted and
        // reported once the backlog drains (`flush_shell`).
        if let ShellPushed::Dropped { lost: 1 } = shell.outbox.push(kind, method, (method, body)) {
            trace::line!(
                trace::Channel::Inputd,
                "DROP target=shell lost=1 capacity={SHELL_CAPACITY}"
            );
        }
    }

    /// Hand the compositor what it has room for now. `Gone` when its channel
    /// closed (the shell was dropped).
    pub(super) fn flush_shell(&mut self) -> Sent {
        let Some(shell) = self.shell.as_mut() else {
            return Sent::Ok;
        };
        if shell.outbox.is_empty() {
            return Sent::Ok;
        }
        let events = shell.events;
        let sent = shell
            .outbox
            .flush(|(method, body)| transmit(events, *method, body));
        match sent {
            Sent::Gone => self.shell_lost(),
            _ => report_drained(&mut shell.outbox),
        }
        sent
    }

    /// Whether the compositor has events waiting for room.
    pub(super) fn shell_backlogged(&self) -> bool {
        self.shell
            .as_ref()
            .is_some_and(|shell| !shell.outbox.is_empty())
    }
}

/// Report a backlog episode that just ended, if it lost events or grew long.
fn report_drained(outbox: &mut ShellBacklog) {
    match outbox.take_drained() {
        Some((lost, peak)) if lost > 0 => trace::line!(
            trace::Channel::Inputd,
            "DROP target=shell lost={lost} peak={peak} drained"
        ),
        Some((_, peak)) if peak >= REPORT_PEAK => {
            trace::line!(trace::Channel::Inputd, "BACKLOG target=shell peak={peak}")
        }
        _ => {}
    }
}

fn transmit(events: Endpoint, method: u32, body: &[u8]) -> Sent {
    let parcel = api::event(api::SHELL_INTERFACE, method, body.to_vec());
    match events.send(&parcel) {
        Ok(()) => Sent::Ok,
        Err(Error::Errno(code)) if code == -errno::EPIPE => Sent::Gone,
        // A full inbox or the sender's queue quota: try again later.
        Err(Error::Errno(code)) if code == -errno::EAGAIN => Sent::Full,
        // Anything else would fail again: drop this event, as before, rather
        // than wedge everything behind it.
        Err(_) => Sent::Ok,
    }
}
