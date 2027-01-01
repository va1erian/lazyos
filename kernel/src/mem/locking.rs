//! Keeping memory in: `mlock` and its relatives, `mincore`, and the same
//! through Messenger (`os.lazy.memory.v1`, docs/architecture/virtual-memory.md).
//!
//! Nothing here takes a page away from a program that touched it, so what
//! locking has to do is bring the pages in now: a program that must not wait
//! for a disk or for a frame later waits here. The mark on the range
//! ([`vma::Vma::keep`]) is what `munlock`, `madvise` and the reports go by.
//! Locked memory is charged like any other, by the user's quota, and there is
//! no limit besides it but what is left free for others ([`walk`]).

mod walk;

use walk::{bring_in, Untouchable, Walk};
#[cfg(lazyos_tests)]
pub use walk::{MORE_SPARE, PAUSE};

use super::vma::{self, Keep, Vma};
use super::{AddressSpace, PAGE_SIZE, USER_TOP};
use crate::arch::aspace as backend;
use crate::fs::openfile::OpenFile;
use crate::ipc::{confine, credentials};
use crate::task;
use alloc::vec::Vec;

/// Why a range could not be locked or looked at.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LockError {
    /// Part of it is not mapped, or may not be touched.
    NotMapped,
    /// No frame is left, or none for this user.
    NoMemory,
    /// The task is being ended.
    Interrupted,
}

/// The pages `[addr, addr + len)` lies in; `None` when it wraps around.
pub fn pages(addr: u64, len: u64) -> Option<(u64, u64)> {
    let end = addr.checked_add(len)?.checked_add(PAGE_SIZE - 1)?;
    Some((
        super::layout::page_down(addr),
        super::layout::page_down(end),
    ))
}

/// The ranges that make up `[start, end)`, when they leave no hole. None for a
/// program whose memory is always in ([`always_in`]).
fn whole(space: AddressSpace, start: u64, end: u64) -> Result<Vec<Vma>, LockError> {
    if end > USER_TOP {
        return Err(LockError::NotMapped);
    }
    if always_in(space) {
        let mut walk = Walk::default();
        for page in (start..end).step_by(PAGE_SIZE as usize) {
            walk.step()?;
            backend::leaf(space, page).ok_or(LockError::NotMapped)?;
        }
        return Ok(Vec::new());
    }
    let mut vmas = vma::find_range(space, start, end);
    vmas.sort_unstable_by_key(|vma| vma.start);
    let mut at = start;
    for vma in &vmas {
        if vma.start > at {
            break;
        }
        at = vma.end;
    }
    if at < end {
        return Err(LockError::NotMapped);
    }
    Ok(vmas)
}

/// Whether the program of `space` has one memory, all of it there and not
/// recorded as ranges: a WebAssembly one.
fn always_in(space: AddressSpace) -> bool {
    !backend::fills_on_demand(space)
}

/// Lock the pages `[start, end)` of the current task's address space, and
/// bring them in if `keep` says so. As on Linux what cannot be brought in stays
/// marked.
pub fn lock(start: u64, end: u64, keep: Keep) -> Result<(), LockError> {
    let space = super::active_space();
    whole(space, start, end)?;
    vma::set_keep(space, start, end, keep);
    if keep != Keep::Present {
        return Ok(());
    }
    bring_in(space, start, end, Untouchable::Refuse)
}

/// Unlock the pages `[start, end)`. They stay where they are.
pub fn unlock(start: u64, end: u64) -> Result<(), LockError> {
    let space = super::active_space();
    whole(space, start, end)?;
    vma::set_keep(space, start, end, Keep::Plain);
    Ok(())
}

/// Lock everything there is, unless `present` is `None`, and choose what becomes
/// of what comes. What may not be touched is passed over, and as on Linux what
/// there is no memory for comes in as it is used.
pub fn lock_all(present: Option<Keep>, future: Keep) -> Result<(), LockError> {
    let space = super::active_space();
    vma::set_future(space, future);
    let Some(keep) = present else {
        return Ok(());
    };
    vma::set_keep(space, 0, USER_TOP, keep);
    if keep != Keep::Present {
        return Ok(());
    }
    bring_in(space, 0, USER_TOP, Untouchable::PassOver)
}

/// Unlock everything there is and will be.
pub fn unlock_all() {
    let space = super::active_space();
    vma::set_future(space, Keep::Plain);
    vma::set_keep(space, 0, USER_TOP, Keep::Plain);
}

/// `[start, end)` is a new mapping, was moved or has grown, or may be touched
/// now: bring in what the program wants in. Other tasks may run meanwhile, so
/// the caller has nothing left to do about the range. It has the memory whatever becomes of this.
pub fn made(start: u64, end: u64) {
    let _ = bring_in(super::active_space(), start, end, Untouchable::PassOver);
}

/// Whether the caller may know which pages of `file` other programs use: as on
/// Linux the one who may write it, or owns it. A confined one never learns it
/// by owning the file, which is its user's and not its own.
fn may_tell(file: &OpenFile) -> bool {
    let cred = credentials::of(task::current());
    let owns = || file.stat().is_ok_and(|meta| meta.uid == cred.uid);
    file.writable() || (!confine::confined(cred.label_id) && (cred.uid == 0 || owns()))
}

/// Whether each page of `[start, end)` is in memory, one after the other to
/// `tell`, which may refuse to hear more (`false`, and the walk ends). A page
/// of a file counts when any program has it in, and always when the caller may
/// not know that ([`may_tell`]).
pub fn present(start: u64, end: u64, mut tell: impl FnMut(bool) -> bool) -> Result<(), LockError> {
    let space = super::active_space();
    let mut walk = Walk::default();
    let vmas = whole(space, start, end)?;
    if always_in(space) {
        let pages = (end - start) / PAGE_SIZE;
        let _ = (0..pages).all(|_| tell(true));
        return Ok(());
    }
    for vma in vmas {
        let file = vma::file_of(space, &vma);
        let told = file.as_ref().is_some_and(|file| may_tell(file));
        let mut page = vma.start;
        while page < vma.end {
            walk.step()?;
            let cached =
                |file: &OpenFile| !told || file.page_is_in(vma.offset_at(page) / PAGE_SIZE);
            let there = backend::leaf(space, page).is_some() || file.as_deref().is_some_and(cached);
            if !tell(there) {
                return Ok(());
            }
            page += PAGE_SIZE;
        }
    }
    Ok(())
}
