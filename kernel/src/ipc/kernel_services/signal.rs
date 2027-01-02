//! `os.lazy.signal.v1` (`idl/signal.midl`): sending, holding back and taking
//! signals, for programs that speak Messenger.
//!
//! Each method is one call of [`crate::task::signal`], which the Linux calls use
//! too, as the calling task. `Take` parks the caller inside its own call.

use alloc::vec::Vec;

use libmessenger::client::Errno;
use libmessenger::server::{bad_reply, Caller, Fault};
use libmessenger::ParcelView;
use messenger_generated::os_lazy_signal_v1 as wire;

use super::{encode, Request};
use crate::arch::time::monotonic_ns;
use crate::task;
use crate::task::signal::{self, NoSignal, SigInfo, SignalError, NSIG};

/// The registry name.
pub const NAME: &str = wire::SERVICE_NAME;
/// The interface id.
pub const INTERFACE: u64 = wire::INTERFACE_ID;

/// Longest wait of one call, well inside the interface's deadline.
pub const WAIT_MAX_MS: u32 = 10_000;

/// Answer one request as the current task.
pub fn serve(parcel: &ParcelView<'_>) -> Vec<u8> {
    let reply = wire::dispatch(&mut Signals, &Request(parcel));
    encode(&reply, || {
        bad_reply(parcel.header.interface_id, parcel.header.method)
    })
}

/// The interface's handler. It keeps nothing between calls.
struct Signals;

impl wire::Server for Signals {
    fn send(&mut self, _cx: &Caller, pid: u32, signal: u32, value: u64) -> Result<(), Fault> {
        let sig = number(signal)?;
        // 0 is the caller's group to `kill`, and nothing else has no number.
        if pid == 0 {
            return Err(Fault::errno(Errno::INVAL));
        }
        signal::kill(task::current(), i64::from(pid), sig, SigInfo::queued(value)).map_err(fault)
    }

    fn send_to_thread(
        &mut self,
        _cx: &Caller,
        pid: u32,
        tid: u32,
        signal: u32,
        value: u64,
    ) -> Result<(), Fault> {
        let sig = number(signal)?;
        if pid == 0 || tid == 0 {
            return Err(Fault::errno(Errno::INVAL));
        }
        if signal::tgid_of(tid as usize) != pid as usize {
            return Err(Fault::errno(Errno::SRCH));
        }
        signal::send_tid(task::current(), tid as usize, sig, SigInfo::queued(value)).map_err(fault)
    }

    fn hold(&mut self, _cx: &Caller, signals: u64) -> Result<u64, Fault> {
        Ok(mask(|held| held | signals))
    }

    fn release(&mut self, _cx: &Caller, signals: u64) -> Result<u64, Fault> {
        Ok(mask(|held| held & !signals))
    }

    fn waiting(&mut self, _cx: &Caller) -> Result<u64, Fault> {
        Ok(signal::pending_blocked(task::current()))
    }

    fn take(&mut self, _cx: &Caller, signals: u64, wait_ms: u32) -> Result<wire::Taken, Fault> {
        if wait_ms > WAIT_MAX_MS {
            return Err(Fault::refuse(Errno::INVAL, "a wait is 10 s at most"));
        }
        let end = monotonic_ns().saturating_add(u64::from(wait_ms) * 1_000_000);
        let (sig, info) = signal::wait_for(signals, Some(end)).map_err(|ended| {
            Fault::errno(match ended {
                NoSignal::TimedOut if wait_ms == 0 => Errno::AGAIN,
                NoSignal::TimedOut => Errno::TIMEDOUT,
                NoSignal::Interrupted => Errno::INTR,
            })
        })?;
        Ok(wire::Taken {
            signal: u32::from(sig),
            code: info.code,
            pid: info.pid as u32,
            uid: info.uid,
            value: info.addr,
        })
    }
}

/// Change what the calling thread holds back; what it held before.
fn mask(change: impl FnOnce(u64) -> u64) -> u64 {
    let me = task::current();
    let before = signal::blocked(me);
    signal::set_blocked(me, change(before));
    before
}

fn number(signal: u32) -> Result<u8, Fault> {
    u8::try_from(signal)
        .ok()
        .filter(|&sig| usize::from(sig) < NSIG)
        .ok_or(Fault::errno(Errno::INVAL))
}

fn fault(error: SignalError) -> Fault {
    Fault::errno(match error {
        SignalError::NoSuchProcess => Errno::SRCH,
        SignalError::NotPermitted => Errno::PERM,
        SignalError::Invalid => Errno::INVAL,
        SignalError::Full => Errno::AGAIN,
    })
}
