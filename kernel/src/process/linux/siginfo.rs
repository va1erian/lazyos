//! Signals that carry something, and taking one by hand: `rt_sigqueueinfo`,
//! `rt_tgsigqueueinfo` (`sigqueue`, `pthread_sigqueue`) and `rt_sigtimedwait`
//! (`sigwait`, `sigwaitinfo`, `sigtimedwait`).

use crate::task;
use crate::task::signal::{self, NoSignal, SigInfo};
use crate::user_ptr;

use super::errno::{err, EAGAIN, EFAULT, EINTR, EINVAL, EPERM};
use super::sig::{answer, signal_number};
use super::time::{deadline_after_ns, timespec_ns};

/// `sizeof(siginfo_t)`.
const INFO_SIZE: usize = 128;

/// The `N` words at `ptr`.
fn read<const N: usize>(ptr: u64) -> Result<[u64; N], u64> {
    let mut words = [0; N];
    for (index, word) in words.iter_mut().enumerate() {
        *word = user_ptr::try_read_at(ptr, index).map_err(|_| err(EFAULT))?;
    }
    Ok(words)
}

/// What a caller says of the signal it queues. About itself (`own`) it may say
/// anything. To another process it may not pass its signal off as the kernel's
/// or as one of `kill` (`EPERM`), and who it is the kernel says: on Linux the
/// receiver has to take the sender's word for it.
fn told(info: u64, sig: u8, own: bool) -> Result<SigInfo, u64> {
    // What follows is nothing the kernel would pass on.
    let told = SigInfo::from_abi(read(info)?, sig);
    if own {
        return Ok(told);
    }
    if told.code >= 0 || told.code == signal::SI_TKILL {
        return Err(err(EPERM));
    }
    Ok(SigInfo {
        addr: told.addr,
        ..SigInfo::sender(told.code)
    })
}

/// A process or thread id, which a C `int` holds: none below 1.
fn id_of(id: u64) -> Option<usize> {
    usize::try_from(id as u32 as i32).ok().filter(|&id| id > 0)
}

/// `rt_sigqueueinfo(pid, sig, info)`: to a process.
pub(super) fn sys_rt_sigqueueinfo(pid: u64, sig: u64, info: u64) -> u64 {
    let Some(sig) = signal_number(sig) else {
        return err(EINVAL);
    };
    let me = task::current();
    let own = id_of(pid) == Some(signal::tgid_of(me));
    let info = match told(info, sig, own) {
        Ok(info) => info,
        Err(code) => return code,
    };
    let Some(pid) = id_of(pid) else {
        return answer(Err(signal::SignalError::NoSuchProcess));
    };
    answer(signal::kill(me, pid as i64, sig, info))
}

/// `rt_tgsigqueueinfo(tgid, tid, sig, info)`: to one thread.
pub(super) fn sys_rt_tgsigqueueinfo(tgid: u64, tid: u64, sig: u64, info: u64) -> u64 {
    let (Some(sig), Some(tgid), Some(tid)) = (signal_number(sig), id_of(tgid), id_of(tid)) else {
        return err(EINVAL);
    };
    let me = task::current();
    let info = match told(info, sig, tgid == signal::tgid_of(me)) {
        Ok(info) => info,
        Err(code) => return code,
    };
    if signal::tgid_of(tid) != tgid {
        return answer(Err(signal::SignalError::NoSuchProcess));
    }
    answer(signal::send_tid(me, tid, sig, info))
}

/// `rt_sigtimedwait(set, info, timeout, sigsetsize)`: the signal taken.
pub(super) fn sys_rt_sigtimedwait(set: u64, info: u64, timeout: u64, sigsetsize: u64) -> u64 {
    wait(set, info, timeout, sigsetsize).unwrap_or_else(|code| code)
}

fn wait(set: u64, info: u64, timeout: u64, sigsetsize: u64) -> Result<u64, u64> {
    if sigsetsize != 8 {
        return Err(err(EINVAL));
    }
    let set = user_ptr::try_read::<u64>(set).map_err(|_| err(EFAULT))?;
    let deadline = match timeout {
        0 => None,
        _ => {
            let [sec, nsec] = read(timeout)?;
            // Negative seconds are beyond any.
            if sec > i64::MAX as u64 || nsec >= 1_000_000_000 {
                return Err(err(EINVAL));
            }
            Some(deadline_after_ns(timespec_ns(sec, nsec)))
        }
    };
    let (sig, taken) = signal::wait_for(set, deadline).map_err(|end| match end {
        NoSignal::TimedOut => err(EAGAIN),
        NoSignal::Interrupted => err(EINTR),
    })?;
    if info != 0 {
        let mut bytes = [0u8; INFO_SIZE];
        for (at, word) in bytes
            .as_chunks_mut::<8>()
            .0
            .iter_mut()
            .zip(taken.to_abi(sig))
        {
            *at = word.to_le_bytes();
        }
        user_ptr::try_copy_to(info, &bytes).map_err(|_| err(EFAULT))?;
    }
    Ok(u64::from(sig))
}
