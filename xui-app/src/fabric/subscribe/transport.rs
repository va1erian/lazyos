//! The kernel seam under [`super::Subscriber`]: the real transport (calls,
//! ring memory, notifications) and the trait a test double implements.

use libmessenger::client::Deadline;

use crate::sys;

use super::super::error::{EINVAL, ENOENT, EPIPE};
use super::super::registry::{release, resolve};
use super::Errno;

/// What the subscriber needs from the kernel. Errors are negative errno.
pub trait Transport {
    /// Send the encoded `request` to the broker and read its reply into
    /// `reply`; returns the reply length. `until` is the method's own bound
    /// (`topics::METHOD_*_DEADLINE`, from `idl/topics.midl`), or
    /// [`Deadline::Poll`]: the broker answers in its service turn or the call
    /// ends at once with `-ETIMEDOUT` ("nothing ready").
    fn call(&mut self, request: &[u8], reply: &mut [u8], until: Deadline) -> Result<usize, Errno>;

    /// Send the encoded one-way `request` (`Kick`) to the broker; `-EAGAIN`
    /// while its queue is full.
    fn send(&mut self, request: &[u8]) -> Result<(), Errno>;

    /// Memory for one event ring of `bytes`: the buffer handle the broker is
    /// given, the address it is mapped at here and the length mapped. It
    /// stays mapped until [`Transport::unmap`] and nothing in this task
    /// touches it but the ring's reader.
    fn map(&mut self, bytes: usize) -> Result<(u64, *mut u8, usize), Errno>;

    /// Release a ring's memory (after its reader is gone).
    fn unmap(&mut self, buffer: u64);

    /// A fresh notification: its wait end (ours) and its signal end (the
    /// broker's).
    fn notify_pair(&mut self) -> Result<(u64, u64), Errno>;

    /// Take the word of a notification's wait end (zero: not signalled).
    fn take(&mut self, notify: u64) -> Result<u64, Errno>;

    /// Close a notification end this task owns (never the broker handle).
    fn close(&mut self, handle: u64);
}

/// The topics-broker well-known name (same as [`super::super::TOPICS_NAME`]).
const BROKER_NAME: &str = super::super::TOPICS_NAME;

/// The syscall-5 transport. The broker endpoint is resolved on first use and
/// cached: it is a handle every client of the service shares, so it is
/// `release`d, never closed (a close would end the broker's receiving side
/// for everyone).
#[derive(Default)]
pub struct SysTransport {
    endpoint: Option<u64>,
}

impl SysTransport {
    /// Nothing resolved yet.
    pub const fn new() -> SysTransport {
        SysTransport { endpoint: None }
    }

    fn endpoint(&mut self) -> Result<u64, Errno> {
        match self.endpoint {
            Some(handle) => Ok(handle),
            None => {
                let handle = resolve(BROKER_NAME)?;
                self.endpoint = Some(handle);
                Ok(handle)
            }
        }
    }
}

impl Transport for SysTransport {
    fn call(&mut self, request: &[u8], reply: &mut [u8], until: Deadline) -> Result<usize, Errno> {
        let handle = self.endpoint()?;
        // Never unbounded on a UI thread. `check_call_bounds.py` names this
        // file as the one raw caller: its bound is the method's generated
        // deadline.
        let deadline = match until {
            Deadline::Never => return Err(-EINVAL),
            until => until.absolute_ticks(sys::clock_ticks()),
        };
        let result = lazyos_sys::msg::call(handle, request, reply, deadline);
        if let Err(code) = result {
            // A handle naming a dead endpoint cannot recover: drop the alias
            // and resolve afresh next time. A timeout keeps it. `EPIPE` also
            // answers a request the broker dropped as too large while it is
            // alive, which is why this is a `release` and not a `close`.
            if code == -ENOENT || code == -EPIPE {
                self.endpoint = None;
                let _ = release(handle);
            }
        }
        result
    }

    fn send(&mut self, request: &[u8]) -> Result<(), Errno> {
        lazyos_sys::msg::send(self.endpoint()?, request)
    }

    fn map(&mut self, bytes: usize) -> Result<(u64, *mut u8, usize), Errno> {
        let (buffer, address, mapped) = lazyos_sys::msg::buffer_create(bytes as u64)?;
        Ok((buffer, address as *mut u8, mapped as usize))
    }

    fn unmap(&mut self, buffer: u64) {
        let _ = lazyos_sys::msg::buffer_close(buffer);
    }

    fn notify_pair(&mut self) -> Result<(u64, u64), Errno> {
        lazyos_sys::msg::notify_create()
    }

    fn take(&mut self, notify: u64) -> Result<u64, Errno> {
        lazyos_sys::msg::notify_take(notify)
    }

    fn close(&mut self, handle: u64) {
        let _ = lazyos_sys::msg::close_handle(handle);
    }
}

impl Drop for SysTransport {
    fn drop(&mut self) {
        if let Some(handle) = self.endpoint.take() {
            let _ = release(handle);
        }
    }
}
