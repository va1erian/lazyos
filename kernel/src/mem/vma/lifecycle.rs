//! The registry's lifecycle: a space's list is made when the space is
//! built, copied at fork, and dropped when the space is torn down.

use super::{find_space, Keep, Space, SPACES};
use crate::mem::AddressSpace;
use alloc::vec::Vec;

/// Start tracking a fresh address space. A space built on a recycled root
/// frame must not inherit a list its predecessor left (a teardown that never
/// came through [`forget`]), so any list on the same root goes, whatever its
/// generation; its files are dropped after the registry lock is released.
pub fn register(aspace: AddressSpace) {
    let old: Vec<Space> = {
        let mut spaces = SPACES.lock();
        let (old, kept): (Vec<Space>, Vec<Space>) = core::mem::take(&mut *spaces)
            .into_iter()
            .partition(|space| space.aspace.same_tables(aspace));
        *spaces = kept;
        spaces.push(Space::new(aspace));
        old
    };
    drop(old);
}

/// Spaces with a VMA list: the registry's size, for leak soaks.
#[cfg(lazyos_tests)]
pub fn space_count() -> usize {
    SPACES.lock().len()
}

/// Drop an address space's list (called when its PML4 is torn down). The
/// files its mappings held go with it, after the registry lock is released.
pub fn forget(aspace: AddressSpace) {
    let gone: Vec<Space> = {
        let mut spaces = SPACES.lock();
        let (gone, kept): (Vec<Space>, Vec<Space>) = core::mem::take(&mut *spaces)
            .into_iter()
            .partition(|space| space.aspace == aspace);
        *spaces = kept;
        gone
    };
    drop(gone);
}

/// Give `child` a copy of `parent`'s list (fork keeps both sides' layout, and
/// the child's file mappings name the same open files). Nothing of it is
/// locked, as on Linux.
pub fn clone_space(parent: AddressSpace, child: AddressSpace) {
    let mut spaces = SPACES.lock();
    let (mut vmas, files, next_file) = find_space(&mut spaces, parent)
        .map(|space| (space.vmas.clone(), space.files.clone(), space.next_file))
        .unwrap_or_else(|| (Vec::new(), Vec::new(), 1));
    for vma in &mut vmas {
        vma.keep = Keep::Plain;
    }
    let replaced = match find_space(&mut spaces, child) {
        Some(space) => Some(core::mem::replace(
            space,
            Space {
                aspace: child,
                vmas,
                files,
                next_file,
                future: Keep::Plain,
            },
        )),
        None => {
            spaces.push(Space {
                aspace: child,
                vmas,
                files,
                next_file,
                future: Keep::Plain,
            });
            None
        }
    };
    drop(spaces);
    drop(replaced);
}
