//! Bringing a locked range in, page by page. It may take seconds and runs inside
//! a system call, so other tasks have their turn meanwhile. Another thread of
//! the program may then change what is mapped: after every pause the walk looks
//! again at what there is.

#[cfg(lazyos_tests)]
use core::sync::atomic::{AtomicUsize, Ordering};

use super::LockError;
use crate::arch::aspace as backend;
use crate::fs::openfile::OpenFile;
use crate::ipc::credentials;
use crate::latency::window::poll_point;
use crate::mem::aspace::{Fault, Kind as LeafKind, Leaf};
use crate::mem::pagefault::{cow_resolve, demand_resolve, Resolve};
use crate::mem::vma::{self, Keep, Kind, Vma};
use crate::mem::{self, AddressSpace, PAGE_SIZE};
use crate::quota::{self, Resource};
use crate::task;

/// Pages between two turns given to other tasks.
const TURN: u64 = 256;

/// The part of the machine's memory locking leaves free, one in so many: the
/// program that locks is told when there is no more, but the next to touch a
/// page when none is left is ended.
const SPARE: usize = 64;

/// Frames to leave free besides [`SPARE`]'s (tests).
#[cfg(lazyos_tests)]
pub static MORE_SPARE: AtomicUsize = AtomicUsize::new(0);

/// Whether locking may still take frames.
fn has_room() -> bool {
    let frames = mem::frame_stats();
    let spare = frames.total / SPARE;
    #[cfg(lazyos_tests)]
    let spare = spare.saturating_add(MORE_SPARE.load(Ordering::Relaxed));
    frames.free > spare
}

/// Runs where other tasks would have their turn (tests).
#[cfg(lazyos_tests)]
pub static PAUSE: crate::sync::lock::Lock<Option<fn()>> =
    crate::sync::lock::Lock::new("locking-pause", None);

/// Whether locking may still fill the reservation `vma`, whose pages are
/// charged as they come (a copy of one that is in costs nothing): as with frames, one in [`SPARE`] of the user's quota
/// is left, as the program that touches a page past it is ended.
fn has_quota(vma: &Vma) -> bool {
    if !vma.reserve {
        return true;
    }
    let uid = credentials::payer_of(task::current());
    let limit = quota::limit(uid, Resource::UserMemory);
    let used = quota::usage(uid, Resource::UserMemory);
    limit.saturating_sub(used) > limit / SPARE as u64
}

/// What becomes of memory that may not be touched, or for which there is no
/// room: the call ends with the error, or goes on with the next range, as on
/// Linux `mlockall` does.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Untouchable {
    Refuse,
    PassOver,
}

/// How far a call has come, over all the ranges it goes through.
#[derive(Default)]
pub(super) struct Walk {
    pages: u64,
}

impl Walk {
    /// Before each page: let interrupts in, and now and then the other tasks.
    /// Whether those had a turn.
    pub(super) fn step(&mut self) -> Result<bool, LockError> {
        poll_point();
        self.pages += 1;
        if !self.pages.is_multiple_of(TURN) {
            return Ok(false);
        }
        #[cfg(lazyos_tests)]
        {
            let hook = *PAUSE.lock();
            if let Some(hook) = hook {
                hook();
                return Ok(true);
            }
        }
        if !task::scheduling() || !task::relax::can_block() {
            return Ok(false);
        }
        if task::signal::fatal_pending() {
            return Err(LockError::Interrupted);
        }
        task::switch::yield_now();
        Ok(true)
    }
}

/// Map every page of `[start, end)` that is to be [`Keep::Present`] and is not
/// mapped, with a copy of its own where the program may write, so that no access
/// faults later.
pub(super) fn bring_in(
    space: AddressSpace,
    start: u64,
    end: u64,
    untouchable: Untouchable,
) -> Result<(), LockError> {
    let mut walk = Walk::default();
    let mut at = start;
    let touchable = |vma: &Vma| vma.prot.0 & 7 != 0;
    // All that is passed over is passed over in one look at the list.
    let wanted = |vma: &Vma| {
        vma.keep == Keep::Present && (untouchable == Untouchable::Refuse || touchable(vma))
    };
    while let Some(vma) = vma::next_in(space, at, end, wanted) {
        if !touchable(&vma) {
            return Err(LockError::NotMapped);
        }
        let pages = (at.max(vma.start), end.min(vma.end));
        at = part(space, &vma, pages, untouchable, &mut walk)?;
    }
    Ok(())
}

/// [`bring_in`] the pages from `at` to `end`, which `vma` has now. Where to go
/// on, looking at what is mapped there again.
fn part(
    space: AddressSpace,
    vma: &Vma,
    (mut at, end): (u64, u64),
    untouchable: Untouchable,
    walk: &mut Walk,
) -> Result<u64, LockError> {
    let file = vma::file_of(space, vma);
    // The first store to a shared file's page marks it changed, so it is left
    // to the program: the page is in, and the fault waits for nothing.
    let write = vma.prot.has_write() && vma.kind != Kind::FileShared;
    while at < end {
        if walk.step()? {
            return Ok(at);
        }
        let leaf = backend::leaf(space, at);
        let was_out = leaf.is_none();
        let resolved = match leaf {
            Some(_) if is_in(space, at, write) => Resolve::Handled,
            leaf if takes_frame(vma, at, leaf, file.as_deref())
                && !(has_room() && (!was_out || has_quota(vma))) =>
            {
                Resolve::OutOfFrames
            }
            Some(_) => cow_resolve(space, at),
            None => demand_resolve(
                space,
                at,
                Fault {
                    addr: at,
                    write,
                    user: true,
                    ..Fault::default()
                },
            ),
        };
        match resolved {
            // While a file was read the mapping may have changed, or another
            // thread have mapped the page, without a copy for this program.
            Resolve::Handled if !is_in(space, at, write) => return Ok(at),
            Resolve::Handled if was_out && vma.file != 0 => return Ok(at + PAGE_SIZE),
            Resolve::Handled => {}
            Resolve::Refused if changed(space, vma, at) => return Ok(at),
            // No room, past the end of a file, or a page that cannot be read:
            // a disk that fails may take long over each.
            _ if untouchable == Untouchable::PassOver => return Ok(vma.end),
            Resolve::OutOfFrames => return Err(LockError::NoMemory),
            Resolve::Refused => return Err(LockError::NotMapped),
        }
        at += PAGE_SIZE;
    }
    Ok(at)
}

/// Whether the page at `at` is mapped, and the program's own if it may `write`.
fn is_in(space: AddressSpace, at: u64, write: bool) -> bool {
    backend::leaf(space, at).is_some_and(|leaf| !(write && leaf.kind == LeafKind::Cow))
}

/// Whether bringing in the page at `at`, mapped as `leaf` says, takes a frame
/// that no program has yet.
fn takes_frame(vma: &Vma, at: u64, leaf: Option<Leaf>, file: Option<&OpenFile>) -> bool {
    match leaf {
        Some(leaf) => mem::frame_refcount(leaf.frame) > 1,
        None => {
            let copies = vma.kind == Kind::FilePrivate && vma.prot.has_write();
            let cached = |file: &OpenFile| file.page_is_in(vma.offset_at(at) / PAGE_SIZE);
            copies || !file.is_some_and(cached)
        }
    }
}

/// Whether the mapping at `at` is no longer as `vma` says (reading a file lets
/// other threads run).
fn changed(space: AddressSpace, vma: &Vma, at: u64) -> bool {
    !vma::find(space, at)
        .is_some_and(|now| now.prot == vma.prot && now.kind == vma.kind && now.file == vma.file)
}
