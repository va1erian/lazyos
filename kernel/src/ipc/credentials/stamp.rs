//! The gate for stamping a task: who may, what may change, and the record of it.

use super::{
    check_stamp, ids, of, reason, set_if, Cred, LabelStamp, TransitionError, AUDIT_INTERFACE,
    AUDIT_METHOD_SET,
};
use crate::ipc::audit::{self, AuditEvent};
use crate::task::{family, MAX_TASKS};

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
/// [`CAP_SETUID`], any widening request, and a target whose label changed while
/// the request was judged are refused with the matching [`TransitionError`]; all
/// of them are recorded in the audit ring.
pub fn transition(
    actor_slot: usize,
    target_slot: usize,
    requested: Cred,
) -> Result<Cred, TransitionError> {
    // A process that went on as another thread is that one. The label to keep
    // is its too: its `execve` may have taken a narrower one.
    let label = LabelStamp::Keep {
        current: of(family::running_as(target_slot)).label_id,
    };
    land(actor_slot, target_slot, requested, label, Lands::OnProcess)
}

/// [`transition`] with an explicit label rule: the labelled-spawn path stamps
/// the new child with [`LabelStamp::Assign`].
pub fn transition_with(
    actor_slot: usize,
    target_slot: usize,
    requested: Cred,
    label: LabelStamp,
) -> Result<Cred, TransitionError> {
    land(actor_slot, target_slot, requested, label, Lands::OnTask)
}

/// Which task a stamp asked for a target is written to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Lands {
    /// The target itself: a new child, or the task that stamps itself.
    OnTask,
    /// The thread the target goes on as, if it is an ended leader.
    OnProcess,
}

/// The stamp itself: asked for the task `target_slot` (the audit record's),
/// written where `lands` says.
fn land(
    actor_slot: usize,
    target_slot: usize,
    requested: Cred,
    label: LabelStamp,
    lands: Lands,
) -> Result<Cred, TransitionError> {
    // As they are now: the record tells who asked, not what they became.
    let actor = of(actor_slot);
    let judged = match label {
        LabelStamp::Keep { current } => current,
        _ => of(target_slot).label_id,
    };
    let verdict = check_stamp(actor_slot, label, requested)
        .and_then(|()| target_ok(actor_slot, target_slot))
        .and_then(|()| write(target_slot, lands, requested, (label, judged)));
    let code = match verdict {
        Ok(_) => reason::TRANSITION_ALLOWED,
        Err(error) => error.reason_code(),
    };
    record_stamp(actor_slot, target_slot, &actor, verdict.is_ok(), code);
    let (landing, before) = verdict?;
    if before.uid != requested.uid || before.gid != requested.gid {
        landed(landing);
    }
    ids::hand_on(landing);
    Ok(requested)
}

/// Write a judged stamp; the slot it landed on and the identity it replaced.
///
/// The verdict was reached without a lock, so what it rests on is compared
/// again in the hold that writes: an `execve` on another CPU may have taken a
/// narrower label since, which the stamp must not undo. For a process the task
/// table is held too (table, then credentials), so it cannot go on as another
/// thread meanwhile either.
fn write(
    target_slot: usize,
    lands: Lands,
    requested: Cred,
    (rule, label_id): (LabelStamp, u32),
) -> Result<(usize, Cred), TransitionError> {
    #[cfg(lazyos_tests)]
    before_write::run(target_slot);
    let stands = |now: &Cred| match rule {
        // Everything but the label is a copy of what the task had, and a
        // stamp that lowered it since must not be undone either.
        LabelStamp::Child => {
            *now == Cred {
                label_id,
                ..requested
            }
        }
        _ => now.label_id == label_id,
    };
    let put = |slot| set_if(slot, stands, requested).map(|before| (slot, before));
    match lands {
        Lands::OnTask => put(target_slot),
        Lands::OnProcess => family::with_running_as(target_slot, put),
    }
    .ok_or(TransitionError::LabelLocked)
}

/// Test hook: run a function between a stamp's verdict and its write, where
/// another CPU could come in. The suite has no other way to be there.
#[cfg(lazyos_tests)]
pub mod before_write {
    use crate::sync::lock::Lock;

    static HOOK: Lock<Option<fn(usize)>> = Lock::new("stamp-hook", None);

    /// Call `hook` with the target's slot in the next stamp that is allowed,
    /// that one alone.
    pub fn once(hook: fn(usize)) {
        *HOOK.lock() = Some(hook);
    }

    /// Take back a hook no stamp has run; whether there was one.
    pub fn clear() -> bool {
        HOOK.lock().take().is_some()
    }

    pub(super) fn run(target_slot: usize) {
        // Taken first: the hook may stamp too.
        let hook = HOOK.lock().take();
        if let Some(hook) = hook {
            hook(target_slot);
        }
    }
}

/// Put a stamp, or its refusal, in the audit ring under `actor`. Takes the task
/// table for a stamp on oneself.
pub(super) fn record_stamp(
    actor_slot: usize,
    target_slot: usize,
    actor: &Cred,
    allow: bool,
    reason_code: u32,
) {
    // The target slot is the correlation id: `messengerctl why` style tools
    // can trace "who stamped this process". A thread that stamps itself is found
    // by its process's pid; `actor_slot` says which thread it was.
    let txn_id = if target_slot == actor_slot {
        family::process_of(target_slot)
    } else {
        target_slot
    };
    audit::record(AuditEvent {
        ticks: crate::task::ticks(),
        actor_slot,
        uid: actor.uid,
        label_id: actor.label_id,
        interface_id: AUDIT_INTERFACE,
        method: AUDIT_METHOD_SET,
        allow,
        reason_code,
        txn_id: txn_id as u64,
    });
}

/// What follows a changed effective id: no parent-death signal any more (Linux's
/// `commit_creds`), for a program that dropped privileges must not be signalled
/// on behalf of the one that started it.
pub(super) fn landed(slot: usize) {
    crate::task::linuxstate::set_pdeathsig_of(slot, 0);
}
