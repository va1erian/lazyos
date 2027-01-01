//! The gate for stamping a task: who may, what may change, and the record of it.

use super::{
    check_stamp, ids, of, reason, set, Cred, LabelStamp, TransitionError, AUDIT_INTERFACE,
    AUDIT_METHOD_SET,
};
use crate::ipc::audit::{self, AuditEvent};
use crate::task::MAX_TASKS;

/// Whether `target` names the actor or a live task.
///
/// The kernel task (slot 0) is the multiplexer: only it may restamp itself, so
/// a privileged service cannot rewrite the kernel's own identity.
pub(super) fn target_ok(actor_slot: usize, target_slot: usize) -> Result<(), TransitionError> {
    if target_slot >= MAX_TASKS
        || (target_slot == crate::task::KERNEL_TASK && actor_slot != crate::task::KERNEL_TASK)
    {
        return Err(TransitionError::BadTarget);
    }
    if target_slot != actor_slot && crate::task::snapshot(target_slot).is_none() {
        return Err(TransitionError::BadTarget);
    }
    Ok(())
}

/// Stamp `target_slot` with `requested`, validated against `actor_slot`'s
/// credentials and audited.
///
/// This is the one userspace-reachable credential write: login sets a freshly
/// spawned shell before it can run, and the elevation service stamps children.
/// Returns the applied credential. Out-of-range or dead targets, missing
/// [`CAP_SETUID`], and any widening request are refused with the matching
/// [`TransitionError`]; all three are recorded in the audit ring.
pub fn transition(
    actor_slot: usize,
    target_slot: usize,
    requested: Cred,
) -> Result<Cred, TransitionError> {
    // A process that went on as another thread is that one. The label to keep
    // is its too: its `execve` may have taken a narrower one.
    let landing = crate::task::family::running_as(target_slot);
    let label = LabelStamp::Keep {
        current: of(landing).label_id,
    };
    land(actor_slot, (target_slot, landing), requested, label)
}

/// [`transition`] with an explicit label rule: the labelled-spawn path stamps
/// the new child with [`LabelStamp::Assign`].
pub fn transition_with(
    actor_slot: usize,
    target_slot: usize,
    requested: Cred,
    label: LabelStamp,
) -> Result<Cred, TransitionError> {
    land(actor_slot, (target_slot, target_slot), requested, label)
}

/// The stamp itself: asked for the task `target_slot` (the audit record's),
/// written to `landing`.
fn land(
    actor_slot: usize,
    (target_slot, landing): (usize, usize),
    requested: Cred,
    label: LabelStamp,
) -> Result<Cred, TransitionError> {
    let verdict =
        check_stamp(actor_slot, label, requested).and_then(|()| target_ok(actor_slot, target_slot));
    let code = match verdict {
        Ok(()) => reason::TRANSITION_ALLOWED,
        Err(error) => error.reason_code(),
    };
    record_stamp(
        actor_slot,
        target_slot,
        &of(actor_slot),
        verdict.is_ok(),
        code,
    );
    verdict?;
    let before = of(landing);
    set(landing, requested);
    if before.uid != requested.uid || before.gid != requested.gid {
        landed(landing);
    }
    ids::hand_on(landing);
    Ok(requested)
}

/// Put a stamp, or its refusal, in the audit ring under `actor`.
pub(super) fn record_stamp(
    actor_slot: usize,
    target_slot: usize,
    actor: &Cred,
    allow: bool,
    reason_code: u32,
) {
    audit::record(AuditEvent {
        ticks: crate::task::ticks(),
        actor_slot,
        uid: actor.uid,
        label_id: actor.label_id,
        interface_id: AUDIT_INTERFACE,
        method: AUDIT_METHOD_SET,
        allow,
        reason_code,
        // The target slot is the correlation id: `messengerctl why` style tools
        // can trace "who stamped this process".
        txn_id: target_slot as u64,
    });
}

/// What follows a changed effective id: no parent-death signal any more (Linux's
/// `commit_creds`), for a program that dropped privileges must not be signalled
/// on behalf of the one that started it.
pub(super) fn landed(slot: usize) {
    crate::task::linuxstate::set_pdeathsig_of(slot, 0);
}
