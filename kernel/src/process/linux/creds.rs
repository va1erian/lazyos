//! Linux credential syscalls (`getuid` family, `setuid` family): the ids are
//! the kernel's per-task ones, and a change is judged, applied and audited by
//! [`credentials::change_ids`] (docs/architecture/identity.md), which
//! `os.lazy.identity.v1` calls too. A refusal is `EPERM`, never a silent
//! success.

use crate::ipc::credentials::{self, Change, Whose};
use crate::task;
use crate::user_ptr;

use super::errno::{err, EFAULT, EINVAL, EPERM};

/// `-1` in a `uid_t`/`gid_t` argument: "leave this id unchanged".
const UNCHANGED: u32 = u32::MAX;

/// Effective `(uid, gid)` of the calling task, for the `execve` auxiliary
/// vector and the owner of a new terminal.
pub(super) fn ids() -> (u32, u32) {
    let cred = credentials::of(task::current());
    (cred.uid, cred.gid)
}

pub(super) fn sys_getid(whose: Whose, effective: bool) -> u64 {
    let ids = credentials::ids_of(task::current(), whose);
    u64::from(if effective { ids.effective } else { ids.real })
}

/// `getresuid(real, effective, saved)` and its group twin.
pub(super) fn sys_getres(whose: Whose, real: u64, effective: u64, saved: u64) -> u64 {
    let ids = credentials::ids_of(task::current(), whose);
    for (at, id) in [
        (real, ids.real),
        (effective, ids.effective),
        (saved, ids.saved),
    ] {
        if user_ptr::try_copy_to(at, &id.to_le_bytes()).is_err() {
            return err(EFAULT);
        }
    }
    0
}

fn change(whose: Whose, change: Change) -> u64 {
    match credentials::change_ids(task::current(), whose, change) {
        Ok(()) => 0,
        Err(_) => err(EPERM),
    }
}

/// An id argument: 32 bits count, and `-1` is none.
fn id(raw: u64) -> Option<u32> {
    Some(raw as u32).filter(|id| *id != UNCHANGED)
}

/// `setuid`/`setgid`: `-1` is `EINVAL`, as on Linux.
pub(super) fn sys_setid(whose: Whose, raw: u64) -> u64 {
    match id(raw) {
        Some(id) => change(whose, Change::One(id)),
        None => err(EINVAL),
    }
}

/// `setreuid`/`setregid` (also what libc's `seteuid` may use).
pub(super) fn sys_setre(whose: Whose, real: u64, effective: u64) -> u64 {
    change(whose, Change::RealEffective(id(real), id(effective)))
}

/// `setresuid`/`setresgid`.
pub(super) fn sys_setres(whose: Whose, real: u64, effective: u64, saved: u64) -> u64 {
    change(whose, Change::Each(id(real), id(effective), id(saved)))
}
