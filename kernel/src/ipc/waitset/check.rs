//! The level re-check: what each kind of source reports now.
//!
//! Runs with no wait-set lock held, since each check takes its source's own
//! lock (`CHANNELS`, the notification table, a descriptor's).

use super::Source;
use crate::ipc::channels;
use crate::ipc::{notify, pipe};

/// A message is queued, the word is set, the descriptor is readable.
pub const READABLE: u32 = 1;
/// The descriptor is writable (descriptor items only).
pub const WRITABLE: u32 = 2;
/// The peer side closed, the notification's peer or object is gone, the
/// descriptor hung up. Always reported.
pub const HANGUP: u32 = 4;
/// The source cannot be checked any more (a descriptor closed). Always
/// reported.
pub const ERROR: u32 = 8;

/// The readiness of `source` now, as far as `interest` asks (hang-ups and
/// errors always), in the waiting task's context (its descriptor table).
pub fn readiness(source: Source, interest: u32) -> u32 {
    let ready = match source {
        Source::Endpoint(endpoint) => endpoint_readiness(endpoint),
        Source::Notify(object) => match notify::pending(object) {
            // The producer is gone for good: a hang-up, beside whatever it
            // signalled before it went.
            Some(word) if word & notify::PEER_GONE != 0 => {
                HANGUP
                    | if word & !notify::PEER_GONE != 0 {
                        READABLE
                    } else {
                        0
                    }
            }
            Some(0) => 0,
            Some(_) => READABLE,
            None => HANGUP,
        },
        Source::Fd(fd) => fd_readiness(fd, interest),
    };
    ready & (interest | HANGUP | ERROR)
}

fn endpoint_readiness(endpoint: u64) -> u32 {
    let (channel, side) = channels::split_object_id(endpoint);
    match channels::side_state(channel, side) {
        // The channel is gone: the next receive says so.
        None => HANGUP,
        Some(state) => {
            let mut ready = 0;
            if state.queued {
                ready |= READABLE;
            }
            if state.peer_closed || state.closed {
                ready |= HANGUP;
            }
            ready
        }
    }
}

fn fd_readiness(fd: usize, interest: u32) -> u32 {
    let mut events = 0u16;
    if interest & READABLE != 0 {
        events |= pipe::POLLIN;
    }
    if interest & WRITABLE != 0 {
        events |= pipe::POLLOUT;
    }
    let Some(revents) = crate::task::fd_poll(fd, events) else {
        return ERROR;
    };
    let mut ready = 0;
    if revents & pipe::POLLIN != 0 {
        ready |= READABLE;
    }
    if revents & pipe::POLLOUT != 0 {
        ready |= WRITABLE;
    }
    if revents & (pipe::POLLHUP | pipe::POLLRDHUP) != 0 {
        ready |= HANGUP;
    }
    if revents & pipe::POLLERR != 0 {
        ready |= ERROR;
    }
    ready
}
