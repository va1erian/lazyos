//! The System V segments an address space has attached (`ipc::sysv::shm`).

use alloc::sync::Arc;
use alloc::vec::Vec;

use super::{Backing, Vma, SPACES};
use crate::ipc::sysv::shm::Segment;
use crate::mem::AddressSpace;

/// A segment attached at an address.
pub struct SegmentAt {
    pub segment: Arc<Segment>,
    /// The ranges that still map it.
    pub pieces: Vec<Vma>,
}

/// The segment `aspace` has attached at `address`, which need not itself be
/// mapped any more: a program can have taken away the front.
pub fn segment_at(aspace: AddressSpace, address: u64) -> Option<SegmentAt> {
    let spaces = SPACES.lock();
    let space = spaces.iter().find(|space| space.aspace == aspace)?;
    let starts_here = |vma: &&Vma| vma.start.checked_sub(vma.file_off) == Some(address);
    let (id, attachment) =
        space
            .vmas
            .iter()
            .filter(starts_here)
            .find_map(|vma| match space.backing(vma.file)? {
                Backing::Segment(attachment) => Some((vma.file, attachment)),
                Backing::File(_) => None,
            })?;
    let pieces = space.vmas.iter().filter(starts_here);
    Some(SegmentAt {
        segment: attachment.segment(),
        pieces: pieces.filter(|vma| vma.file == id).copied().collect(),
    })
}

/// How many times `aspace` has a segment attached.
pub fn segments_attached(aspace: AddressSpace) -> usize {
    let spaces = SPACES.lock();
    let space = spaces.iter().find(|space| space.aspace == aspace);
    space.map_or(0, |space| {
        let all = space.files.iter();
        all.filter(|(_, backing)| matches!(backing, Backing::Segment(_)))
            .count()
    })
}

/// Whether `vma` of `aspace` may become writable: anything but a segment that
/// was attached for reading.
pub fn segment_may_write(aspace: AddressSpace, vma: &Vma) -> bool {
    let spaces = SPACES.lock();
    let space = spaces.iter().find(|space| space.aspace == aspace);
    match space.and_then(|space| space.backing(vma.file)) {
        Some(Backing::Segment(attachment)) => attachment.writable(),
        _ => true,
    }
}
