//! Copy-on-write address-space cloning (`fork`), split out of `mem/mod.rs` so
//! that file does not keep growing (issue #194). MMIO leaves (issue #240) are
//! never inherited: a forked child does not own the parent's device claim.

use super::aspace::{Kind, Leaf};
use super::{
    active_space, backend, free_user_table, new_user_table, share_frame, switch_to, vma,
    AddressSpace,
};

/// Share the private user window (PML4 entries `0..USER_PML4_ENTRIES`) of
/// `parent` with a fresh address space using copy-on-write: both keep the
/// same frames with an extra reference, read-only; the first writer gets a
/// private copy (see [`cow_fault`]). Flushes the parent's TLB. The entries
/// above the window are shared with the kernel by `new_user_table`.
pub fn clone_user_table(parent_space: AddressSpace) -> Option<AddressSpace> {
    let child_space = new_user_table()?;
    // SAFETY: the parent is the caller's live space and the child is fresh
    // and not yet visible to anyone else.
    let cloned =
        unsafe { backend::clone_private(parent_space.root(), child_space.root(), inherit) };
    let failed = cloned.is_err();
    if failed {
        // What was copied before the failure is linked into the child, so
        // its teardown gives back every reference taken. The child has no
        // VMA list yet, so `free_user_table` only drops frames.
        free_user_table(child_space);
    } else {
        // Fork inherits the parent's layout: the child can demand-fault and
        // `mprotect` exactly the same ranges.
        vma::clone_space(parent_space, child_space);
    }
    // Our own leaves may now be read-only (or were restored by a failed
    // clone), so drop stale writable TLB entries either way, on every CPU
    // that may be running a thread of the parent.
    switch_to(active_space());
    super::tlb::shootdown_all();
    if failed {
        None
    } else {
        Some(child_space)
    }
}

/// What the child of a `fork` maps for the parent's leaf `leaf`, and what the
/// parent's becomes: `Err` when the frame cannot take another reference.
#[allow(clippy::result_unit_err)]
fn inherit(leaf: Leaf) -> Result<Option<(Leaf, Leaf)>, ()> {
    match leaf.kind {
        // Device MMIO is not RAM and belongs to the parent's claim, and a DMA
        // buffer is shared with a device, not copy-on-write memory: the
        // child simply does not get the mapping.
        Kind::Mmio | Kind::Dma => Ok(None),
        // A shared mapping stays shared: the child maps the same frame with
        // the same protection, one more reference, no COW.
        Kind::Shared => {
            if !share_frame(leaf.frame) {
                return Err(());
            }
            Ok(Some((leaf, leaf)))
        }
        // Share the frame read-only and mark it copy-on-write in both.
        Kind::Anon | Kind::Cow => {
            if !share_frame(leaf.frame) {
                return Err(());
            }
            let cow = Leaf {
                prot: leaf.prot.read_only(),
                kind: Kind::Cow,
                ..leaf
            };
            Ok(Some((cow, cow)))
        }
    }
}
