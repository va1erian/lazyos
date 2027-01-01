//! `mlock`, `mlock2`, `munlock`, `mlockall`, `munlockall` and `mincore`:
//! the arguments and the errors, around [`crate::mem::locking`].

use crate::mem::locking::{self, LockError};
use crate::mem::vma::Keep;
use crate::mem::{PAGE_SIZE, USER_TOP};
use crate::user_ptr;

use super::errno::{err, EAGAIN, EFAULT, EINTR, EINVAL, ENOMEM};

const MLOCK_ONFAULT: u64 = 1;

const MCL_CURRENT: u64 = 1;
const MCL_FUTURE: u64 = 2;
const MCL_ONFAULT: u64 = 4;

fn answer(result: Result<(), LockError>) -> u64 {
    match result {
        Ok(()) => 0,
        Err(LockError::NotMapped) => err(ENOMEM),
        Err(LockError::NoMemory) => err(EAGAIN),
        Err(LockError::Interrupted) => err(EINTR),
    }
}

/// `mlock2(addr, len, flags)`; `mlock` has no flags.
pub(super) fn sys_mlock(addr: u64, len: u64, flags: u64) -> u64 {
    if flags & !MLOCK_ONFAULT != 0 {
        return err(EINVAL);
    }
    let Some((start, end)) = locking::pages(addr, len) else {
        return err(EINVAL);
    };
    answer(locking::lock(start, end, keep(flags & MLOCK_ONFAULT != 0)))
}

/// `munlock(addr, len)`.
pub(super) fn sys_munlock(addr: u64, len: u64) -> u64 {
    let Some((start, end)) = locking::pages(addr, len) else {
        return err(EINVAL);
    };
    answer(locking::unlock(start, end))
}

/// `mlockall(flags)`.
pub(super) fn sys_mlockall(flags: u64) -> u64 {
    let what = flags & (MCL_CURRENT | MCL_FUTURE);
    if flags & !(MCL_CURRENT | MCL_FUTURE | MCL_ONFAULT) != 0 || what == 0 {
        return err(EINVAL);
    }
    let keep = keep(flags & MCL_ONFAULT != 0);
    let asked = |flag| (flags & flag != 0).then_some(keep);
    answer(locking::lock_all(
        asked(MCL_CURRENT),
        asked(MCL_FUTURE).unwrap_or_default(),
    ))
}

fn keep(on_fault: bool) -> Keep {
    if on_fault {
        Keep::OnFault
    } else {
        Keep::Present
    }
}

/// `munlockall()`.
pub(super) fn sys_munlockall() -> u64 {
    locking::unlock_all();
    0
}

/// `mincore(addr, len, vec)`: a byte for each page, 1 when it is in memory.
pub(super) fn sys_mincore(addr: u64, len: u64, vec: u64) -> u64 {
    if !addr.is_multiple_of(PAGE_SIZE) {
        return err(EINVAL);
    }
    let Some((start, end)) = locking::pages(addr, len).filter(|&(_, end)| end <= USER_TOP) else {
        return err(ENOMEM);
    };
    let mut buffer = [0u8; 256];
    let (mut filled, mut written, mut fault) = (0usize, 0u64, false);
    let mut flush = |bytes: &[u8]| {
        let to = vec.checked_add(written);
        fault = to.is_none_or(|to| user_ptr::try_copy_to(to, bytes).is_err());
        written += bytes.len() as u64;
        !fault
    };
    let walked = locking::present(start, end, |there| {
        buffer[filled] = u8::from(there);
        filled += 1;
        if filled < buffer.len() {
            return true;
        }
        filled = 0;
        flush(&buffer)
    });
    if let Err(error) = walked {
        return answer(Err(error));
    }
    if filled > 0 {
        flush(&buffer[..filled]);
    }
    if fault {
        err(EFAULT)
    } else {
        0
    }
}
