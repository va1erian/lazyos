//! Signal vocabulary: dispositions, alt stacks, `siginfo`, saved registers and the per-process table.

use super::*;
use crate::ipc::credentials;

/// Whether `code` for `sig` is a fault code whose `siginfo_t` carries
/// `si_addr` (rather than the sender's pid/uid). Positive codes below
/// `SI_KERNEL` are the per-signal fault codes.
pub(super) fn is_fault_info(sig: u8, code: i32) -> bool {
    matches!(sig, SIGSEGV | SIGILL | SIGFPE | SIGBUS) && (1..SI_KERNEL).contains(&code)
}

/// The standard action a signal takes with the default disposition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DefaultAction {
    /// End the process (exit status 128 + signo).
    Term,
    /// End the process; the core-dump flavour is informational here.
    Core,
    /// Park the whole process until `SIGCONT`.
    Stop,
    /// Resume a stopped process.
    Cont,
    /// Drop the signal.
    Ignore,
}

/// The kernel-defined disposition of a signal, from Linux's tables.
pub fn default_action(sig: u8) -> DefaultAction {
    match sig {
        SIGCHLD | SIGURG | SIGWINCH => DefaultAction::Ignore,
        SIGSTOP | SIGTSTP | SIGTTIN | SIGTTOU => DefaultAction::Stop,
        SIGCONT => DefaultAction::Cont,
        SIGQUIT | SIGILL | SIGTRAP | SIGABRT | SIGBUS | SIGFPE | SIGSEGV | SIGXCPU | SIGXFSZ
        | SIGSYS => DefaultAction::Core,
        _ => DefaultAction::Term,
    }
}

/// Whether a signal with this `disposition` does nothing.
pub(super) fn ignores(disposition: Disposition, sig: u8) -> bool {
    match disposition {
        Disposition::Ignore => true,
        Disposition::Default => default_action(sig) == DefaultAction::Ignore,
        Disposition::Handler { .. } => false,
    }
}

/// What a process has installed for a signal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disposition {
    /// Kernel default (see [`default_action`]).
    Default,
    /// Explicitly dropped (`SIG_IGN`).
    Ignore,
    /// A user handler: address, `sa_flags`, the restorer (musl's `__restore_rt`),
    /// and the `sa_mask` applied while the handler runs. The mask is a
    /// Linux `sigset_t` ([`bit`](super::bit)).
    Handler {
        handler: u64,
        flags: u64,
        restorer: u64,
        mask: u64,
    },
}

/// The alternate signal stack of a process (`sigaltstack`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AltStack {
    pub sp: u64,
    pub size: u64,
    pub enabled: bool,
}

impl AltStack {
    pub const DISABLED: AltStack = AltStack {
        sp: 0,
        size: 0,
        enabled: false,
    };
}

/// `siginfo_t` fields the kernel fills in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SigInfo {
    pub code: i32,
    pub pid: usize,
    pub uid: u32,
    pub addr: u64,
}

impl SigInfo {
    /// A signal sent by a user process (kill/tkill/tgkill).
    pub const fn user(pid: usize, code: i32) -> Self {
        SigInfo {
            code,
            pid,
            uid: 0,
            addr: 0,
        }
    }

    /// What a signal the current task sends says of it: its process and its
    /// real user.
    pub fn sender(code: i32) -> Self {
        let me = current();
        SigInfo {
            code,
            pid: tgid_of(me),
            uid: credentials::ids_of(me, credentials::Whose::User).real,
            addr: 0,
        }
    }

    /// The same for a queued signal (`sigqueue`), with its `value`.
    pub fn queued(value: u64) -> Self {
        SigInfo {
            addr: value,
            ..Self::sender(SI_QUEUE)
        }
    }

    /// The first 32 bytes of its `siginfo_t` as signal `sig`'s; nothing but
    /// zeros follows them.
    pub fn to_abi(self, sig: u8) -> [u64; 4] {
        let code = u64::from(self.code as u32);
        if is_fault_info(sig, self.code) {
            return [u64::from(sig), code, self.addr, 0];
        }
        let sender = self.pid as u32 as u64 | u64::from(self.uid) << 32;
        [u64::from(sig), code, sender, self.addr]
    }

    /// What a `siginfo_t` that starts with `words` says as signal `sig`'s.
    pub fn from_abi(words: [u64; 4], sig: u8) -> Self {
        let code = words[1] as u32 as i32;
        if is_fault_info(sig, code) {
            return Self::fault(code, words[2]);
        }
        SigInfo {
            code,
            pid: words[2] as u32 as usize,
            uid: (words[2] >> 32) as u32,
            addr: words[3],
        }
    }

    /// A POSIX timer's expiry: `pid` carries `si_tid`, `uid` the overrun
    /// count and `addr` the `sigev_value` (frame offsets 16, 20 and 24).
    pub const fn timer(id: usize, overrun: u32, value: u64) -> Self {
        SigInfo {
            code: SI_TIMER,
            pid: id,
            uid: overrun,
            addr: value,
        }
    }

    /// A message queue's `mq_notify`: the sender of the message, and the
    /// `sigev_value` in `addr`.
    pub const fn message_queue(pid: usize, uid: u32, value: u64) -> Self {
        SigInfo {
            code: SI_MESGQ,
            pid,
            uid,
            addr: value,
        }
    }

    /// A synchronous fault reported by the kernel.
    pub const fn fault(code: i32, addr: u64) -> Self {
        SigInfo {
            code,
            pid: 0,
            uid: 0,
            addr,
        }
    }

    /// A kernel-generated asynchronous event (child exit, terminal INTR).
    pub const fn kernel() -> Self {
        SigInfo {
            code: SI_KERNEL,
            pid: 0,
            uid: 0,
            addr: 0,
        }
    }
}

/// Failures mapped to errno by `process::linux`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignalError {
    /// No live process with that pid.
    NoSuchProcess,
    /// The target exists but the sender's credentials do not allow signalling
    /// it (different uid without `CAP_KILL`, or the kernel task).
    NotPermitted,
    /// Bad signal number or bad action.
    Invalid,
    /// A queued signal that no longer fits ([`QUEUED_MAX`]).
    Full,
}
