//! Signal vocabulary: dispositions, alt stacks, `siginfo`, saved registers and the per-process table.

use super::*;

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

impl Disposition {
    /// Whether `sig`, handled this way, does nothing to a process that runs.
    pub fn ignores(self, sig: u8) -> bool {
        match self {
            Disposition::Ignore => true,
            Disposition::Default => matches!(
                default_action(sig),
                DefaultAction::Ignore | DefaultAction::Cont
            ),
            Disposition::Handler { .. } => false,
        }
    }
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
}
