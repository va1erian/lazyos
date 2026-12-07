//! Getting events to the compositor without losing any.
//!
//! The compositor's channel holds 64 messages; a compositor stalled for a
//! moment fills it with pointer moves. What does not fit waits in the shell's
//! [`ShellOutbox`] (`inputmap::shellbox`: moves merge, edges and notices keep
//! their order) and goes out on the next pass of the service loop, which
//! wakes every `BACKLOG_TICKS` while anything waits. (The kernel does ring
//! when the compositor's inbox gains room, but only for Linux endpoint
//! descriptors' `POLLOUT`; a native `wait_any` wakes on arrivals alone, so
//! the backlog rides the same short timer as the client backlogs, and only
//! while it is not empty.) Only a compositor that
//! stays stalled past `SHELL_CAPACITY` waiting events loses any, and then
//! explicitly: `INPUTD:DROP target=shell lost=1 ...` at the first loss and
//! `INPUTD:DROP target=shell lost=<n> peak=<n> drained` once it drains. A
//! backlog that drained after reaching `REPORT_PEAK` events is reported as
//! `INPUTD:BACKLOG target=shell peak=<n>`.

use alloc::vec::Vec;
use user::trace;

use inputmap::outbox::Sent;
use inputmap::shellbox::{Kind, Offered, ShellOutbox, ShellPushed, SHELL_CAPACITY};
use user::messenger::input::{self as api, shell_wire};
use user::messenger::{errno, Endpoint, Error};

use super::hub::{Encoded, Hub};

/// Backlog peaks at or above this are worth a line once they drain.
const REPORT_PEAK: usize = 64;

/// Shell events the kernel refused for good: at most this many lines per
/// window (10 ms ticks).
static REFUSED: tracefmt::Budget = tracefmt::Budget::new(8, 100);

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
        // One flush point: `offer` hands the backlog over first.
        let Some(shell) = self.shell.as_mut() else {
            return;
        };
        let events = shell.events;
        let offered = shell
            .outbox
            .offer(kind, method, (method, body), |(method, body)| {
                transmit(events, *method, body)
            });
        // An episode the offer's own flush ended is reported first.
        report_drained(&mut shell.outbox);
        match offered {
            Offered::Gone => self.shell_lost(),
            // The first loss of an episode only: the rest are counted and
            // reported once the backlog drains or the compositor goes
            // (`report_lost_shell`).
            Offered::Queued(ShellPushed::Dropped { lost: 1 }) => trace::line!(
                trace::Channel::Inputd,
                "DROP target=shell lost=1 capacity={SHELL_CAPACITY}"
            ),
            _ => {}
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

/// The compositor went away mid-episode: what it lost, and what still waited
/// for it (discarded with its channel).
pub(super) fn report_lost_shell(outbox: &ShellBacklog) {
    if outbox.lost() > 0 || !outbox.is_empty() {
        trace::line!(
            trace::Channel::Inputd,
            "DROP target=shell lost={} discarded={} peak={} gone",
            outbox.lost(),
            outbox.len(),
            outbox.peak()
        );
    }
}

/// Report a backlog episode that just ended, if it lost events or grew long.
fn report_drained(outbox: &mut ShellBacklog) {
    match outbox.take_ended() {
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
        // than wedge everything behind it, and say so.
        Err(error) => {
            if trace::within(&REFUSED, trace::Channel::Inputd) {
                trace::line!(
                    trace::Channel::Inputd,
                    "DROP target=shell method={method} errno={}",
                    error.errno().unwrap_or(0)
                );
            }
            Sent::Ok
        }
    }
}
