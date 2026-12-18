//! `poll_oneoff`: wait for clocks and descriptors, parked on the same wait
//! the Linux `poll` uses (the scan records what it looked at, and only
//! those objects' events, or the earliest clock, wake it). Never a spin.

use alloc::vec::Vec;

use super::user::{bytes, put, put_u32};
use super::Ret;
use crate::task::{self, WakeReason};
use wasiabi::layout::{event, subscription, Subscribe, EVENT_BYTES, SUBSCRIPTION_BYTES};
use wasiabi::{clock, errno, eventtype};

/// Most subscriptions one call takes (Linux's `poll` bound).
const SUBSCRIPTIONS_MAX: u64 = 1024;
/// `poll` event bits: readable, writable, error, hung up, not open.
const POLLIN: u16 = 0x001;
const POLLOUT: u16 = 0x004;
const POLLERR: u16 = 0x008;
const POLLHUP: u16 = 0x010;
const POLLNVAL: u16 = 0x020;

/// One subscription, its clock turned into a monotonic deadline.
enum Wait {
    /// Due at this monotonic nanosecond, or `NOTSUP` for a clock not kept.
    Clock(Result<u64, u16>),
    Fd {
        fd: u32,
        events: u16,
        kind: u8,
    },
}

/// The monotonic deadline of a clock subscription.
fn deadline(id: u32, timeout: u64, abstime: bool) -> Result<u64, u16> {
    let now = crate::arch::time::monotonic_ns();
    match (id, abstime) {
        (clock::MONOTONIC, true) => Ok(timeout),
        (clock::REALTIME, true) => Ok(crate::wallclock::wall_to_monotonic_ns(
            timeout / 1_000_000_000,
            timeout % 1_000_000_000,
        )),
        (clock::MONOTONIC | clock::REALTIME, false) => Ok(now.saturating_add(timeout)),
        _ => Err(errno::NOTSUP),
    }
}

/// The `count` subscriptions at `ptr`.
fn read(ptr: u64, count: u64) -> Result<Vec<(u64, Wait)>, u16> {
    if count == 0 || count > SUBSCRIPTIONS_MAX {
        return Err(errno::INVAL);
    }
    let raw = bytes(ptr, count * SUBSCRIPTION_BYTES as u64)?;
    let mut waits = Vec::with_capacity(raw.len() / SUBSCRIPTION_BYTES);
    for one in raw.chunks_exact(SUBSCRIPTION_BYTES) {
        let mut entry = [0u8; SUBSCRIPTION_BYTES];
        entry.copy_from_slice(one);
        let (userdata, what) = subscription(&entry).ok_or(errno::INVAL)?;
        let wait = match what {
            Subscribe::Clock {
                id,
                timeout,
                abstime,
            } => Wait::Clock(deadline(id, timeout, abstime)),
            Subscribe::Read(fd) => Wait::Fd {
                fd,
                events: POLLIN,
                kind: eventtype::FD_READ,
            },
            Subscribe::Write(fd) => Wait::Fd {
                fd,
                events: POLLOUT,
                kind: eventtype::FD_WRITE,
            },
        };
        waits.push((userdata, wait));
    }
    Ok(waits)
}

/// The events of `waits` ready now (each descriptor looked at is recorded
/// by the scan that wakes the wait).
fn scan(waits: &[(u64, Wait)]) -> Vec<[u8; EVENT_BYTES]> {
    let now = crate::arch::time::monotonic_ns();
    let mut ready = Vec::new();
    for (userdata, wait) in waits {
        match wait {
            Wait::Clock(Err(code)) => ready.push(event(*userdata, *code, eventtype::CLOCK, 0)),
            Wait::Clock(Ok(due)) if *due <= now => {
                ready.push(event(*userdata, errno::SUCCESS, eventtype::CLOCK, 0))
            }
            Wait::Clock(_) => {}
            Wait::Fd { fd, events, kind } => {
                let revents = task::fd_poll(*fd as usize, *events).unwrap_or(POLLNVAL);
                if revents & POLLNVAL != 0 {
                    ready.push(event(*userdata, errno::BADF, *kind, 0));
                } else if revents & POLLHUP != 0 {
                    let hung = event(*userdata, errno::SUCCESS, *kind, 0);
                    ready.push(wasiabi::layout::hangup(hung));
                } else if revents & (*events | POLLERR) != 0 {
                    ready.push(event(*userdata, errno::SUCCESS, *kind, 0));
                }
            }
        }
    }
    ready
}

/// `poll_oneoff(in, out, count, nevents)`.
pub(super) fn poll_oneoff(input: u64, output: u64, count: u64, nevents: u64) -> Ret {
    let waits = read(input, count)?;
    let earliest = waits
        .iter()
        .filter_map(|(_, wait)| match wait {
            Wait::Clock(Ok(due)) => Some(*due),
            _ => None,
        })
        .min();
    loop {
        task::poll_scan_begin();
        let ready = scan(&waits);
        if !ready.is_empty() {
            let flat: Vec<u8> = ready.iter().flatten().copied().collect();
            put(output, &flat)?;
            return put_u32(nevents, ready.len() as u32);
        }
        match task::wait_poll_keyed_ns(earliest) {
            WakeReason::Woken | WakeReason::TimedOut => {}
            WakeReason::Interrupted if !task::signal::wait_interrupted(task::current()) => {}
            WakeReason::Interrupted => return Err(errno::INTR),
        }
    }
}
