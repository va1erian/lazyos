//! The requester's half of a provider slot: one request through the slot,
//! waiting for the daemon in slices (see the module docs of [`super`]).

use core::sync::atomic::{AtomicU32, Ordering};

use fused::wire::{Op, Reply, Request, FLAG_NODE, MAX_PAYLOAD};

use super::{
    now, park, test_hook, Phase, Slot, State, DEAD_AFTER_TIMEOUTS, MEDIA_REQUEST_TICKS,
    REQUEST_TICKS, SLICE_TICKS, SLOTS,
};
use crate::fs::vfs::FsError;
use crate::task::{self, wait::WaitQueue};

/// Send `request` (its tag is filled in here) with a payload made of
/// `parts` to provider `index` of registration `epoch`, and wait for the
/// reply. Returns the reply and how many bytes of `out` its data filled.
pub(super) fn transact(
    index: usize,
    epoch: u64,
    mut request: Request,
    parts: &[&[u8]],
    out: &mut [u8],
) -> Result<(Reply, usize), FsError> {
    let slot = SLOTS.get(index).ok_or(FsError::Io)?;
    if !task::relax::can_block() {
        report_unparkable();
        return Err(FsError::Io);
    }
    let payload_len: usize = parts.iter().map(|part| part.len()).sum();
    if payload_len > MAX_PAYLOAD {
        return Err(FsError::Invalid);
    }
    // Only requests by node (an open file's reads and writes) and the flush
    // get the stick's patience. A path operation no longer holds a mount
    // table while it waits (`fs/vfs/table.rs`), but it still holds up every
    // path call on this mount, the one request at a time the slot serves.
    let patient = request.op & FLAG_NODE != 0 || request.op & 0xFFFF == Op::Flush as u64;
    let ticks = if patient && slot.state.lock().media {
        MEDIA_REQUEST_TICKS
    } else {
        REQUEST_TICKS
    };
    // Take the request slot. Requests queue here (they no longer queue on a
    // mount table), first come first (`Ticket`), so the wait is bounded by
    // the slot's progress, not by this request's own budget: while the slot
    // keeps changing hands within `window` (a request ahead may have a
    // stick's patience), the daemon is answering and a queued request waits
    // on, at most `window` for each request ahead of it when it came. A slot
    // that stops moving fails the request, and only a request's own wait for
    // its reply counts toward the provider's death. A task being killed
    // stops waiting at once.
    let window = if slot.state.lock().media {
        ticks.max(MEDIA_REQUEST_TICKS)
    } else {
        ticks
    };
    let ticket = Ticket::take(slot);
    let mut slot_deadline = now() + window;
    let cap = now() + window.saturating_mul(ticket.ahead + 1);
    let mut last_tag = None;
    let tag = loop {
        if task::signal::fatal_pending() || test_hook::doomed() {
            return Err(FsError::Io);
        }
        {
            let mut state = slot.state.lock();
            if !current(&state, epoch) {
                return Err(FsError::Io);
            }
            // Being ejected: nothing new reaches the volume. What was
            // queued before the stop is still answered.
            if state.stopping {
                return Err(FsError::Io);
            }
            if !state.busy && state.waiters.front() == Some(&ticket.number) {
                state.waiters.pop_front();
                test_hook::took(slot.index, ticket.number);
                state.busy = true;
                state.next_tag += 1;
                request.tag = state.next_tag;
                state.request = request;
                let mut at = 0;
                for part in parts {
                    state.bounce[at..at + part.len()].copy_from_slice(part);
                    at += part.len();
                }
                state.payload_len = payload_len;
                state.reply_cap = out.len().min(MAX_PAYLOAD);
                state.phase = Phase::Queued;
                state.stats.requests += 1;
                break request.tag;
            }
            if last_tag != Some(state.next_tag) {
                last_tag = Some(state.next_tag);
                slot_deadline = now() + window;
            }
        }
        if now() >= slot_deadline.min(cap) {
            return Err(FsError::Io);
        }
        wait(slot, &slot.idle, slot_deadline.min(cap));
    };
    drop(ticket);
    // The reply's budget starts once the request is the daemon's to answer.
    let deadline = now() + ticks;
    slot.work.notify_all();
    let result = await_reply(slot, epoch, tag, deadline, out);
    // Every waiter looks: only the front one may take the slot.
    slot.idle.notify_all();
    // A daemon asked to stop is waiting for the slot to go idle.
    if slot.state.lock().stopping {
        slot.work.notify_all();
    }
    if result.is_err() {
        slot.state.lock().stats.errors += 1;
    }
    result
}

/// A requester's place in the queue for the slot. Dropped, it leaves the
/// queue (if it did not take the slot) and wakes the others, one of which
/// may now be in front.
struct Ticket<'a> {
    slot: &'a Slot,
    number: u64,
    /// Requests ahead of this one when it came: the one holding the slot
    /// and those waiting.
    ahead: u64,
}

impl<'a> Ticket<'a> {
    fn take(slot: &'a Slot) -> Ticket<'a> {
        let mut state = slot.state.lock();
        state.next_ticket += 1;
        let number = state.next_ticket;
        let ahead = state.waiters.len() as u64 + u64::from(state.busy);
        state.waiters.push_back(number);
        test_hook::ticket_taken(number);
        Ticket {
            slot,
            number,
            ahead,
        }
    }
}

impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        let mut state = self.slot.state.lock();
        let waiting = state.waiters.iter().position(|&n| n == self.number);
        if let Some(at) = waiting {
            state.waiters.remove(at);
            test_hook::left(at, state.waiters.len());
            drop(state);
            self.slot.idle.notify_all();
        }
    }
}

/// Whether `state` is still the live provider of registration `epoch`.
fn current(state: &State, epoch: u64) -> bool {
    state.registered && state.alive && state.epoch == epoch
}

/// Wait for request `tag`, then release the slot.
fn await_reply(
    slot: &Slot,
    epoch: u64,
    tag: u64,
    deadline: u64,
    out: &mut [u8],
) -> Result<(Reply, usize), FsError> {
    loop {
        {
            let mut state = slot.state.lock();
            // The slot is never freed while this request holds it busy.
            debug_assert!(state.request.tag == tag && state.epoch == epoch);
            if let Phase::Done(result) = state.phase {
                let reply = state.reply;
                // `reply` refused data longer than the request's room.
                let len = (reply.data_len as usize).min(state.reply_cap);
                if result.is_ok() {
                    out[..len].copy_from_slice(&state.bounce[..len]);
                }
                state.timeouts = 0;
                release(&mut state);
                return result.map(|()| (reply, len));
            }
            if !state.alive || !task::live(state.owner) {
                state.alive = false;
                release(&mut state);
                super::REAP.store(true, Ordering::Release);
                return Err(FsError::Io);
            }
            if now() >= deadline {
                state.timeouts += 1;
                state.stats.timeouts += 1;
                if state.timeouts >= DEAD_AFTER_TIMEOUTS {
                    state.alive = false;
                    super::REAP.store(true, Ordering::Release);
                    serial_println!(
                        "fuse: {}: provider stopped answering; dead",
                        super::mount::point_of(&state.name, state.media)
                    );
                }
                release(&mut state);
                return Err(FsError::Io);
            }
        }
        wait(slot, &slot.done, (now() + SLICE_TICKS).min(deadline));
    }
}

/// Park until `deadline`, or let the test's fake daemon run instead.
fn wait(slot: &Slot, queue: &WaitQueue, deadline: u64) {
    if test_hook::serve(slot.index) {
        return;
    }
    park(queue, deadline);
}

/// Free the request slot: a late reply to this tag is now stale.
fn release(state: &mut State) {
    state.phase = Phase::Idle;
    state.busy = false;
}

/// A request from a context that cannot park: say so once.
fn report_unparkable() {
    static SEEN: AtomicU32 = AtomicU32::new(0);
    if SEEN.fetch_add(1, Ordering::Relaxed) == 0 {
        serial_println!("fuse: request from a context that cannot sleep; failed");
    }
}
