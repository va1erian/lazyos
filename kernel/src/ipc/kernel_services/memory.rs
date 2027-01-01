//! `os.lazy.memory.v1` (`idl/memory.midl`): keeping the calling program's own
//! memory in. Every method is what the Linux call of its name does, by the same
//! functions ([`locking`]), for the address space of the current task.

use alloc::vec::Vec;

use libmessenger::client::Errno;
use libmessenger::server::{bad_reply, Caller, Fault};
use libmessenger::ParcelView;
use messenger_generated::os_lazy_memory_v1 as wire;

use super::{encode, Request};
use crate::mem::locking::{self, LockError};
use crate::mem::vma::{self, Keep};

/// The registry name.
pub const NAME: &str = wire::SERVICE_NAME;
/// The interface id.
pub const INTERFACE: u64 = wire::INTERFACE_ID;

/// Most bytes [`wire::Server::resident`] looks at.
const RESIDENT_MAX: u64 = 1 << 30;

/// Answer one request as the current task.
pub fn serve(parcel: &ParcelView<'_>) -> Vec<u8> {
    let reply = wire::dispatch(&mut Memory, &Request(parcel));
    encode(&reply, || {
        bad_reply(parcel.header.interface_id, parcel.header.method)
    })
}

/// The interface's handler. It keeps nothing between calls.
struct Memory;

impl wire::Server for Memory {
    fn lock(
        &mut self,
        _cx: &Caller,
        address: u64,
        length: u64,
        on_fault: bool,
    ) -> Result<(), Fault> {
        let (start, end) = range(address, length)?;
        locking::lock(start, end, keep(on_fault)).map_err(refused)
    }

    fn unlock(&mut self, _cx: &Caller, address: u64, length: u64) -> Result<(), Fault> {
        let (start, end) = range(address, length)?;
        locking::unlock(start, end).map_err(refused)
    }

    fn lock_all(&mut self, _cx: &Caller, scope: u32, on_fault: bool) -> Result<(), Fault> {
        let keep = keep(on_fault);
        let (present, future) = match scope {
            wire::SCOPE_PRESENT => (Some(keep), Keep::Plain),
            wire::SCOPE_COMING => (None, keep),
            wire::SCOPE_BOTH => (Some(keep), keep),
            _ => return Err(Fault::errno(Errno::INVAL)),
        };
        locking::lock_all(present, future).map_err(refused)
    }

    fn unlock_all(&mut self, _cx: &Caller) -> Result<(), Fault> {
        locking::unlock_all();
        Ok(())
    }

    fn locked(&mut self, _cx: &Caller) -> Result<u64, Fault> {
        Ok(vma::locked_bytes(crate::mem::active_space()))
    }

    fn resident(&mut self, _cx: &Caller, address: u64, length: u64) -> Result<u64, Fault> {
        if length > RESIDENT_MAX {
            return Err(Fault::errno(Errno::INVAL));
        }
        let (start, end) = range(address, length)?;
        let mut pages = 0;
        let count = |there| {
            pages += u64::from(there);
            true
        };
        locking::present(start, end, count).map_err(refused)?;
        Ok(pages)
    }
}

fn keep(on_fault: bool) -> Keep {
    if on_fault {
        Keep::OnFault
    } else {
        Keep::Present
    }
}

fn range(address: u64, length: u64) -> Result<(u64, u64), Fault> {
    locking::pages(address, length).ok_or_else(|| Fault::errno(Errno::INVAL))
}

fn refused(error: LockError) -> Fault {
    Fault::errno(match error {
        LockError::NotMapped => Errno::NOMEM,
        LockError::NoMemory => Errno::AGAIN,
        LockError::Interrupted => Errno::INTR,
    })
}
