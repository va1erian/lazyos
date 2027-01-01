//! How a thread is scheduled, for `os.lazy.process.v1`: what `sched_getattr`
//! and `sched_setattr` do ([`super::schedattr`]), by the same functions.
//! The errors are Linux errnos.

use messenger_generated::os_lazy_process_v1 as wire;

use super::errno::{EINVAL, ESRCH};
use super::schedattr::{self, Reset, SchedChange};
use crate::task;

/// The policies of the interface and Linux's numbers for them.
const POLICIES: [(u32, u32); 3] = [
    (wire::SCHED_POLICY_OTHER, schedattr::SCHED_OTHER),
    (wire::SCHED_POLICY_BATCH, schedattr::SCHED_BATCH),
    (wire::SCHED_POLICY_IDLE, schedattr::SCHED_IDLE),
];

/// How thread `tid` is scheduled; 0 is the caller.
pub(crate) fn get(tid: u32) -> Result<wire::Scheduling, u64> {
    let state = task::sched_read(slot(tid)?).ok_or(ESRCH)?;
    let known = POLICIES
        .iter()
        .find(|(_, linux)| *linux == u32::from(state.policy));
    Ok(wire::Scheduling {
        policy: known.ok_or(EINVAL)?.0,
        nice: i32::from(state.nice),
        reset_on_fork: state.reset_on_fork,
    })
}

/// Change it, as far as the caller may.
pub(crate) fn set(tid: u32, new: &wire::Scheduling) -> Result<(), u64> {
    let known = POLICIES.iter().find(|(wire, _)| *wire == new.policy);
    let change = SchedChange {
        policy: Some(known.ok_or(EINVAL)?.1),
        nice: Some(new.nice),
        reset: if new.reset_on_fork {
            Reset::Set
        } else {
            Reset::Clear
        },
        ..SchedChange::default()
    };
    schedattr::apply(slot(tid)?, &change)
}

fn slot(tid: u32) -> Result<usize, u64> {
    schedattr::named(tid as usize).ok_or(ESRCH)
}
