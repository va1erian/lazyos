//! A range that goes elsewhere with what it maps (`mremap`).

use super::{find_space, insert_in, Vma, SPACES};
use crate::mem::AddressSpace;

/// Record that `vma` of `aspace`, which names what it maps, is at `[start, end)`
/// too, until the caller takes the old range away.
///
/// Both go by one name: the address space holds a file or a segment once, in
/// however many parts it is moved. And while the file's pages of the old range
/// are written back, the new one is known to map them.
pub fn insert_moved(aspace: AddressSpace, start: u64, end: u64, vma: &Vma) {
    let dropped = {
        let mut spaces = SPACES.lock();
        let Some(space) = find_space(&mut spaces, aspace) else {
            return;
        };
        insert_in(&mut space.vmas, Vma { start, end, ..*vma });
        space.prune()
    };
    drop(dropped);
}
