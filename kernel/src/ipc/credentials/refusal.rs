//! How a stamp was judged, for its caller and for the audit ring.

/// Machine-readable reasons copied into credential-transition audit records.
pub mod reason {
    /// The transition passed every check and was applied.
    pub const TRANSITION_ALLOWED: u32 = 1;
    /// The actor does not hold [`CAP_SETUID`](super::super::CAP_SETUID).
    pub const TRANSITION_NOT_PRIVILEGED: u32 = 2;
    /// The request would grant uid 0 or capability bits the actor lacks.
    pub const TRANSITION_WIDENING: u32 = 3;
    /// The target slot does not name the actor or a live task.
    pub const TRANSITION_BAD_TARGET: u32 = 4;
    /// The request would change a label a task already carries, or set one
    /// anywhere but on a child being created. Also when the label, or a task's
    /// own identity, changed while its stamp was judged.
    pub const TRANSITION_LABEL_LOCKED: u32 = 5;
    /// A labelled task's spawn into a `dev:` label its rules do not allow, or
    /// one that holds no approved rule set (`ipc::devspawn`).
    pub const TRANSITION_DEV_NOT_ALLOWED: u32 = 6;
    /// A task changed its own ids and kept the one it started with to come back
    /// to. Recorded only while allowed calls are traced.
    pub const IDS_MOVED: u32 = 7;
    /// The same, back to user 0 and its capabilities.
    pub const IDS_RETURNED: u32 = 8;
    /// A task left the user or the group it started with for good, by asking or
    /// by starting a program while lowered.
    pub const IDS_CHANGED: u32 = 9;
    /// The same, when the user it left is 0.
    pub const IDS_GAVE_UP_ROOT: u32 = 10;
}

/// Why a credential transition was refused. Every variant is audited with its
/// [`reason`] code before the caller sees it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TransitionError {
    /// The actor does not hold [`CAP_SETUID`](super::CAP_SETUID).
    NotPrivileged,
    /// The request would gain privilege the actor does not hold.
    Widening,
    /// The target is not the actor and not a live task.
    BadTarget,
    /// The request would change a label (labels go from `0` to a value once,
    /// on a child being created, and never change afterwards).
    LabelLocked,
    /// A spawn into a `dev:` label the caller's rules do not allow, or that
    /// holds no approved rule set.
    DevNotAllowed,
}

impl TransitionError {
    /// The audit reason code for this refusal.
    pub const fn reason_code(self) -> u32 {
        match self {
            TransitionError::NotPrivileged => reason::TRANSITION_NOT_PRIVILEGED,
            TransitionError::Widening => reason::TRANSITION_WIDENING,
            TransitionError::BadTarget => reason::TRANSITION_BAD_TARGET,
            TransitionError::LabelLocked => reason::TRANSITION_LABEL_LOCKED,
            TransitionError::DevNotAllowed => reason::TRANSITION_DEV_NOT_ALLOWED,
        }
    }
}
