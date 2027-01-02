//! The Messenger interfaces the kernel serves itself
//! (docs/architecture/kernel-services.md).
//!
//! Each is an interface in `idl/` with generated code, a well-known name in
//! the registry and a function that runs inside the caller's call
//! (`channels::served`). Name policy, the call's ACL and the audit ring treat
//! it like any service; what differs is who does the work: the caller, with
//! its own user, groups and label.
//!
//! * [`fswatch`]: `os.lazy.fswatch.v1`, being told of changes to files.
//! * [`identity`]: `os.lazy.identity.v1`, the caller's own ids.
//! * [`memory`]: `os.lazy.memory.v1`, keeping the caller's own memory in.
//! * [`process`]: `os.lazy.process.v1`, the processes of the system.
//! * [`mqueue`]: `os.lazy.mqueue.v1`, POSIX message queues by name.
//! * [`shm`]: `os.lazy.shm.v1`, POSIX shared memory objects by name.
//! * [`signal`]: `os.lazy.signal.v1`, sending and taking signals.
//! * [`sysvipc`]: `os.lazy.sysvipc.v1`, the System V IPC objects by number.
//! * [`vfs`]: `os.lazy.vfs.v1`, files by path.

use alloc::string::String;
use alloc::vec::Vec;

use libmessenger::server::{Caller, Incoming};
use libmessenger::{Object, Parcel, ParcelView};

use super::channels::{self, Serve};
use super::handles::{self, rights};
use super::{credentials, registry};
use crate::task;

pub mod fswatch;
pub mod identity;
pub mod memory;
pub mod mqueue;
pub mod process;
pub mod shm;
pub mod signal;
pub mod sysvipc;
pub mod vfs;

/// Every kernel service: its name, its interface and what answers it.
const SERVICES: &[(&str, u64, Serve)] = &[
    (fswatch::NAME, fswatch::INTERFACE, fswatch::serve),
    (identity::NAME, identity::INTERFACE, identity::serve),
    (memory::NAME, memory::INTERFACE, memory::serve),
    (process::NAME, process::INTERFACE, process::serve),
    (mqueue::NAME, mqueue::INTERFACE, mqueue::serve),
    (shm::NAME, shm::INTERFACE, shm::serve),
    (signal::NAME, signal::INTERFACE, signal::serve),
    (sysvipc::NAME, sysvipc::INTERFACE, sysvipc::serve),
    (vfs::NAME, vfs::INTERFACE, vfs::serve),
];

/// Register every service under its name, unless it is there. Called from
/// `kernel_main`, in kernel context: the kernel task's handles keep the shared
/// channels open for the life of the system.
pub fn publish() -> Result<(), &'static str> {
    for &(name, interface, serve) in SERVICES {
        if registry::lookup(name).is_ok() {
            continue;
        }
        let handle = channels::open_served(task::KERNEL_TASK, serve, rights::ALL)
            .map_err(|error| error.message())?;
        let entry =
            handles::get_for_task(task::KERNEL_TASK, handle).map_err(|error| error.message())?;
        registry::register(
            task::KERNEL_TASK,
            name,
            entry.kind,
            entry.rights,
            entry.object_id,
            &[interface],
            0,
        )
        .map_err(|error| error.message())?;
    }
    Ok(())
}

/// A request as a generated `dispatch` reads it.
struct Request<'a>(&'a ParcelView<'a>);

impl Incoming for Request<'_> {
    fn interface_id(&self) -> u64 {
        self.0.header.interface_id
    }

    fn method(&self) -> u32 {
        self.0.header.method
    }

    /// The calling task as the kernel knows it. A handler does not authorize
    /// on it: what it calls judges the current task itself.
    fn caller(&self) -> Caller {
        let slot = task::current();
        let cred = credentials::of(slot);
        Caller {
            uid: cred.uid,
            gid: cred.gid,
            caps: cred.caps,
            label_id: cred.label_id,
            session: cred.session,
            sender: slot as u64,
        }
    }

    /// `channels::served` refuses a request that carries objects.
    fn decode<T>(
        &self,
        decoder: impl FnOnce(&[u8], &[Object]) -> Result<T, libmessenger::Error>,
    ) -> Result<T, libmessenger::Error> {
        decoder(self.0.body(), &[])
    }
}

/// Most bytes of data in one answer: with what goes around them they fit the
/// reply buffer of every client library (`channels/served.rs`).
const PART_MAX: usize = 16 * 1024;

/// The first of `names` in byte order, as many as one answer holds. The caller
/// asks again for what comes after the last of them.
fn first_names(mut names: Vec<String>) -> Vec<String> {
    /// What goes around a name in a parcel, at most.
    const NAME_COST: usize = 16;
    names.sort_unstable();
    crate::latency::window::poll_point();
    let mut room = PART_MAX;
    let fits = names.iter().take_while(|name| {
        let cost = name.len() + NAME_COST;
        let fits = cost <= room;
        room = room.saturating_sub(cost);
        fits
    });
    names.truncate(fits.count());
    names
}

/// The bytes of a reply; `fallback` (a reply that surely encodes) when the
/// value was too large for a parcel.
fn encode(reply: &Parcel, fallback: impl FnOnce() -> Parcel) -> Vec<u8> {
    let mut bytes = Vec::new();
    if reply.encode(&mut bytes).is_err() {
        bytes.clear();
        // An error field with a short sentence always fits.
        let _ = fallback().encode(&mut bytes);
    }
    bytes
}
