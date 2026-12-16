//! `mprotect` on the page tables: change the rights of the resident pages of a
//! range (W^X flips for a JIT, `PROT_EXEC` on the heap or stack).

use super::*;

/// Apply `prot` to the present user pages of `[start, end)` in `table`.
///
/// A copy-on-write page that another address space still shares keeps its
/// frame and its COW mark: the new protection only says what this space may
/// do, and the copy is taken by the first store ([`cow_fault`]), so a child
/// that flips a forked code page RX -> RW -> RX copies it only when it writes.
/// A COW page nobody else holds any more is just private again (P6.6). Each
/// changed PTE is flushed with `invlpg`: this is the point where a page loses
/// (or gains) execute permission, and a stale TLB entry would keep the old
/// right. The flush is local as each page changes and goes to the other
/// CPUs once, for the whole range, before the call returns (a stale entry
/// on another CPU would keep the old right there;
/// docs/architecture/virtual-memory.md, "Executable memory"). Always returns true; the `bool` is kept for
/// callers that treat a refusal as `ENOMEM`.
pub fn protect_range(space: AddressSpace, start: u64, end: u64, prot: vma::Prot) -> bool {
    // Pages of a `MAP_SHARED` file mapping gain write access through the
    // write-protection fault (which dirties them), never here.
    let shared_files: alloc::vec::Vec<_> = vma::find_range(space, start, end)
        .into_iter()
        .filter(|piece| piece.kind == vma::Kind::FileShared)
        .collect();
    let wanted = aspace::Prot::of_vma(prot);
    let mut flush = tlb::Batch::new();
    backend::for_each_leaf(space.root(), start, end, |va, old| {
        if !old.prot.user {
            return aspace::Visit::Keep;
        }
        let mut new = aspace::Leaf {
            prot: wanted,
            ..old
        };
        if old.kind == aspace::Kind::Cow && super::frame_refcount(old.frame) == 1 {
            new.kind = aspace::Kind::Anon;
        }
        let shared_file = || shared_files.iter().any(|piece| piece.contains(va));
        if new.kind == aspace::Kind::Cow || (!old.prot.write && shared_file()) {
            // Still shared, or a file page not yet dirtied: read-only until
            // the first store.
            new.prot = new.prot.read_only();
        }
        flush.cover(va);
        // A writable leaf gets a writable walk (issue #853): the backend's
        // in-place replace sees to it.
        aspace::Visit::Set(new)
    });
    flush.finish();
    true
}
