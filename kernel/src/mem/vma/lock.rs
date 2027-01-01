//! Which ranges a program asked to keep in memory (`mlock`, and
//! `os.lazy.memory.v1`). [`crate::mem::locking`] brings their pages in.

use super::{change, ensure_space, Vma, SPACES};
use crate::mem::AddressSpace;

/// Whether a range is to stay in memory.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum Keep {
    /// It is like any other.
    #[default]
    Plain,
    /// It is locked, and its pages come in when they are first used.
    OnFault,
    /// It is locked and was brought in at once, and so is what it grows by.
    Present,
}

/// Lock or unlock what lies in `[start, end)`.
pub fn set_keep(aspace: AddressSpace, start: u64, end: u64, keep: Keep) {
    change(aspace, start, end, |vma: &mut Vma| vma.keep = keep);
}

/// Choose for the ranges `aspace` gets from now on.
pub fn set_future(aspace: AddressSpace, future: Keep) {
    ensure_space(&mut SPACES.lock(), aspace).future = future;
}

/// The lowest range of `aspace` that is `wanted` and has a part of
/// `[start, end)`.
pub fn next_in(
    aspace: AddressSpace,
    start: u64,
    end: u64,
    wanted: impl Fn(&Vma) -> bool,
) -> Option<Vma> {
    let spaces = SPACES.lock();
    let space = spaces.iter().find(|space| space.aspace == aspace)?;
    let within = space
        .vmas
        .iter()
        .filter(|vma| start < end && vma.start < end && vma.end > start && wanted(vma));
    within.min_by_key(|vma| vma.start).copied()
}

/// How many bytes of `aspace` are locked.
pub fn locked_bytes(aspace: AddressSpace) -> u64 {
    let spaces = SPACES.lock();
    let space = spaces.iter().find(|space| space.aspace == aspace);
    space.map_or(0, |space| {
        let locked = space.vmas.iter().filter(|vma| vma.keep != Keep::Plain);
        locked.map(|vma| vma.len()).sum()
    })
}
