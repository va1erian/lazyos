//! The generated `os.lazy.vfs.v1` client over the kernel's own channel calls,
//! so a case drives the service exactly as a program does, less the copy
//! across the syscall gate.

use libmessenger::client::{CallError, CallFailure, Deadline, Errno, Handle, Retry, Transport};
use libmessenger::Parcel;
use messenger_generated::os_lazy_vfs_v1 as wire;

use super::*;
use crate::ipc::{channels, handles, kernel_services, registry};

/// Channel calls as the current task.
pub(crate) struct Direct;

impl Transport for Direct {
    fn call_flags(&self) -> u16 {
        0
    }

    fn resolve(&self, name: &str, _until: Deadline) -> Result<Handle, Errno> {
        registry::resolve(task::current(), name).map_err(|_| Errno::NOENT)
    }

    fn call(
        &self,
        handle: Handle,
        request: &Parcel,
        _until: Deadline,
        _retry: Retry,
    ) -> Result<Parcel, CallFailure> {
        let failed = |_| CallFailure::delivered(Errno::IO);
        let mut bytes = Vec::new();
        request
            .encode(&mut bytes)
            .map_err(|_| CallFailure::undelivered(Errno::INVAL))?;
        let reply = channels::call(handle, request.header.method, &bytes, None).map_err(failed)?;
        Parcel::decode(&reply).map_err(|_| CallFailure::delivered(Errno::BADMSG))
    }

    fn send(&self, _handle: Handle, _request: &Parcel) -> Result<(), Errno> {
        Err(Errno::NOSYS)
    }

    fn release(&self, handle: Handle) {
        let _ = channels::release_endpoint(handle);
    }
}

pub(crate) type Client = wire::Client<Direct>;

/// Run `body` with the kernel's services published in an empty fabric.
pub(crate) fn with_services(
    body: impl FnOnce(&Client) -> Result<(), String>,
) -> Result<(), String> {
    published(|| match Client::try_connect(Direct) {
        Ok(client) => body(&client),
        Err(error) => Err(format!("connect: {}", error.message())),
    })
}

/// [`with_services`] for a case that connects by itself.
pub(crate) fn published(body: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    let clear = || {
        handles::reset_for_task(task::KERNEL_TASK);
        channels::reset();
        registry::reset();
    };
    clear();
    kernel_services::publish()?;
    let result = body();
    clear();
    result
}

/// The errno a call failed with; `0` when it did not.
pub(crate) fn code<T>(result: Result<T, CallError>) -> u64 {
    match result {
        Ok(_) => 0,
        Err(error) => error.code().unsigned_abs(),
    }
}
