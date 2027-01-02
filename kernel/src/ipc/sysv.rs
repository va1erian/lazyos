//! System V IPC (docs/architecture/sysv-ipc.md): shared memory segments,
//! message queues and sets of semaphores, each found by a number and kept until
//! somebody removes it.
//!
//! One set of objects, two ways in. The Linux calls (`process::linux::sysv`)
//! and `os.lazy.sysvipc.v1` (`ipc::kernel_services::sysvipc`) come through the
//! same functions here, as the calling task.
//!
//! Locking: each kind has one table ([`table::Table`]) that knows the objects,
//! who owns them and what their modes allow. It is a leaf: an object is taken
//! out of it, and used or dropped with the table unlocked.

use crate::fs::vfs::{confine_gate, Id, Path};
use crate::ipc::confine::Access;

pub mod msg;
pub mod sem;
pub mod shm;
mod table;

pub use table::{Get, Header, Which, OBJECTS_MAX, USER_OBJECTS};

/// The key that finds nothing: every object made with it is a new one.
pub const PRIVATE: i32 = 0;

/// What a caller wants of an object, as the bits of a mode.
pub const READ: u16 = 0o4;
pub const ALTER: u16 = 0o2;

/// Where Linux lists the objects. The rules of a confined label name them all
/// by this path: a number says nothing about whose an object is.
const DIRECTORY: &str = fhs::mount::SYSVIPC;

/// Why an operation was refused.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    /// No object of that key.
    NotFound,
    /// There is one already.
    Exists,
    /// The object's mode does not allow it.
    Access,
    /// Only its owner may; or the caller's label does not cover System V IPC.
    NotPermitted,
    /// A bad number, size or argument, or an id without an object.
    Invalid,
    /// There are as many as the caller or the system may have.
    NoSpace,
    NoMemory,
    /// A message longer than the buffer, or too many operations at once.
    TooBig,
    /// A semaphore the set does not have.
    NoSemaphore,
    /// A semaphore's value would leave its range.
    Range,
    /// It cannot be done now, and the caller does not wait.
    WouldBlock,
    /// No message of the kind, and the caller does not wait.
    NoMessage,
    /// The object was removed while the caller waited for it.
    Removed,
    TimedOut,
    Interrupted,
}

/// Refuse a caller whose label is confined and was not given `accesses`.
fn judge(caller: Id, accesses: &[Access]) -> Result<(), Error> {
    let path = Path::parse(DIRECTORY);
    for &access in accesses {
        confine_gate(caller, &path, access).map_err(|_| Error::NotPermitted)?;
    }
    Ok(())
}

/// [`judge`] for what `want` asks of an object.
fn judge_for(caller: Id, want: u16) -> Result<(), Error> {
    if want & ALTER != 0 {
        judge(caller, &[Access::Write])?;
    }
    if want != ALTER {
        // To ask for nothing is to look.
        judge(caller, &[Access::Read])?;
    }
    Ok(())
}

/// The calling process, as `getpid` names it.
fn caller_pid() -> usize {
    crate::task::family::process_of(crate::task::current())
}
