//! What the threads of a Linux process share besides memory itself: its break,
//! its `mmap` cursor and what is left of its robust list budget.

use alloc::vec::Vec;

use super::{current, TASKS};
use crate::mem::AddressSpace;
use crate::process::linux::robust::ROBUST_LIST_LIMIT;
use crate::sync::lock::Lock;

/// Linux `brk`/`mmap` bump state, keyed by PML4 so threads share it.
#[derive(Clone, Copy)]
pub(super) struct Bump {
    pub(super) aspace: AddressSpace,
    /// Where the break started (the end of the image): `brk` never goes below.
    pub(super) brk_start: u64,
    pub(super) brk: u64,
    pub(super) mmap_next: u64,
    /// Robust list entries its dead threads may still have looked at: one list's
    /// worth for the whole process, so a thousand threads cannot leave behind
    /// a thousand lists of work.
    pub(super) robust_left: usize,
}

/// Taken after the task table or alone, never before it; only the heap after it.
static BUMPS: Lock<Vec<Bump>> = Lock::new("process bumps", Vec::new());

/// Register the shared bump state for a new address space whose break starts
/// (and currently is) at `brk`. Updates an existing entry as well: freed PML4
/// frames are recycled, so a stale entry must not leak into the new space.
pub fn register_bumps(aspace: AddressSpace, brk: u64, mmap_next: u64) {
    set_bumps(Bump {
        aspace,
        brk_start: brk,
        brk,
        mmap_next,
        robust_left: ROBUST_LIST_LIMIT,
    });
}

/// Install `bump` as its address space's state (see [`register_bumps`]).
pub(super) fn set_bumps(bump: Bump) {
    let mut bumps = BUMPS.lock();
    match bumps.iter_mut().find(|old| old.aspace == bump.aspace) {
        Some(old) => *old = bump,
        None => bumps.push(bump),
    }
}

/// Drop the bump state of a torn-down address space.
pub fn forget_bumps(aspace: AddressSpace) {
    BUMPS.lock().retain(|bump| bump.aspace != aspace);
}

/// Run `f` on the current address space's bump state.
pub(super) fn with_bump<R>(f: impl FnOnce(&mut Bump) -> R) -> Option<R> {
    let aspace = TASKS.lock()[current()].as_ref()?.aspace;
    let mut bumps = BUMPS.lock();
    bumps.iter_mut().find(|bump| bump.aspace == aspace).map(f)
}

/// The bump state of a given address space, if it has one.
pub(super) fn bump_for_aspace(aspace: AddressSpace) -> Option<Bump> {
    BUMPS
        .lock()
        .iter()
        .find(|bump| bump.aspace == aspace)
        .copied()
}

/// Entries of robust lists the kernel still looks at for dead threads of
/// `aspace`.
pub fn robust_left(aspace: AddressSpace) -> usize {
    bump_for_aspace(aspace).map_or(ROBUST_LIST_LIMIT, |bump| bump.robust_left)
}

/// `looked` entries were looked at for a dead thread of `aspace`.
pub(super) fn spend_robust(aspace: AddressSpace, looked: usize) {
    let mut bumps = BUMPS.lock();
    if let Some(bump) = bumps.iter_mut().find(|bump| bump.aspace == aspace) {
        bump.robust_left = bump.robust_left.saturating_sub(looked);
    }
}
