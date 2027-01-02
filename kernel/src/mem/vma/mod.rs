//! Per-address-space virtual memory areas (VMAs).
//!
//! A [`Vma`] is a page-aligned `[start, end)` range plus its access protection
//! and its purpose. Page tables remain the source of truth for what is
//! *present*; the VMA list is the source of truth for what *may become*
//! present ([`crate::mem::demand_fault`] consults it) and for what `munmap`/
//! `mprotect` are allowed to touch.
//!
//! Lists are keyed by the [`AddressSpace`] handle in a global registry, the
//! same pattern as `task::BUMPS`, so all tasks of an address space share one
//! list, as `clone(CLONE_VM)` threads require. The handle is `Copy` and is
//! shared by those tasks, so the list cannot live in it.

use crate::mem::AddressSpace;
use alloc::sync::Arc;
use alloc::vec::Vec;
use spin::Mutex;

use crate::fs::openfile::OpenFile;
use crate::mem::PAGE_SIZE;

mod lifecycle;
mod lock;
mod moved;
mod segments;
mod types;
#[cfg(lazyos_tests)]
pub use lifecycle::space_count;
pub use lifecycle::{clone_space, forget, register};
pub use lock::{locked_bytes, next_in, set_future, set_keep, Keep};
pub use moved::insert_moved;
pub use segments::{segment_at, segment_may_write, segments_attached};
pub use types::{Backing, Kind, Prot, Unmapped, Vma};

/// The VMAs of one address space, keyed by its handle.
struct Space {
    aspace: AddressSpace,
    vmas: Vec<Vma>,
    /// What the mappings of this space name, by [`Vma::file`] id.
    files: Vec<(u32, Backing)>,
    /// The id the next file mapping gets.
    next_file: u32,
    /// Whether the ranges made from now on are to stay in memory.
    future: Keep,
}

impl Space {
    fn new(aspace: AddressSpace) -> Space {
        Space {
            aspace,
            vmas: Vec::new(),
            files: Vec::new(),
            next_file: 1,
            future: Keep::Plain,
        }
    }

    fn backing(&self, id: u32) -> Option<&Backing> {
        self.files
            .iter()
            .find(|(file, _)| *file == id)
            .map(|(_, backing)| backing)
    }

    fn file(&self, id: u32) -> Option<Arc<OpenFile>> {
        self.backing(id)?.file().map(Arc::clone)
    }

    /// Forget what no VMA names any more; the caller drops it after the
    /// registry lock is released (the last close of a file can do I/O).
    fn prune(&mut self) -> Vec<Backing> {
        let vmas = &self.vmas;
        let mut dropped = Vec::new();
        let mut index = 0;
        while index < self.files.len() {
            let id = self.files[index].0;
            if vmas.iter().any(|vma| vma.file == id) {
                index += 1;
            } else {
                dropped.push(self.files.remove(index).1);
            }
        }
        dropped
    }
}

/// All address spaces' VMA lists. A `Vec` scan is fine at this scale (a
/// handful of spaces, a handful of VMAs each).
static SPACES: Mutex<Vec<Space>> = Mutex::new(Vec::new());

fn align_down(address: u64) -> u64 {
    address & !(PAGE_SIZE - 1)
}

fn align_up(address: u64) -> u64 {
    // Saturating: an end address near `u64::MAX` just stays on its page.
    address.saturating_add(PAGE_SIZE - 1) & !(PAGE_SIZE - 1)
}

fn find_space(spaces: &mut [Space], aspace: AddressSpace) -> Option<&mut Space> {
    spaces.iter_mut().find(|space| space.aspace == aspace)
}

#[allow(clippy::expect_used)] // INVARIANT: see the comment at the lookup
fn ensure_space(spaces: &mut Vec<Space>, aspace: AddressSpace) -> &mut Space {
    if spaces.iter().all(|space| space.aspace != aspace) {
        spaces.push(Space::new(aspace));
    }
    // INVARIANT: the branch above just pushed a `Space` with this exact
    // `aspace`, and nothing between the push and this lookup can remove it
    // (single-threaded, no reentrancy here), so the find always succeeds.
    find_space(spaces, aspace).expect("space was just inserted")
}

/// Record `[start, end)` with `prot`/`kind`, coalescing with adjacent VMAs that
/// agree and overwriting any different mapping already inside the range
/// (`MAP_FIXED` semantics: the new intent wins).
pub fn insert(aspace: AddressSpace, start: u64, end: u64, prot: Prot, kind: Kind) {
    insert_mapped(aspace, start, end, prot, kind, false, None);
}

/// [`insert`] for a reservation ([`Vma::reserve`]): its quota charge is its
/// resident pages, not its length.
pub fn insert_reserve(aspace: AddressSpace, start: u64, end: u64, prot: Prot, kind: Kind) {
    insert_mapped(aspace, start, end, prot, kind, true, None);
}

/// [`insert`] a range that is `template` moved or grown: the same protection,
/// purpose, charging and locking (`mremap`). One that names what it maps is
/// [`insert_moved`]'s.
pub fn insert_like(aspace: AddressSpace, start: u64, end: u64, template: &Vma) {
    insert_mapped(
        aspace,
        start,
        end,
        template.prot,
        template.kind,
        template.reserve,
        None,
    );
    set_keep(aspace, start, end, template.keep);
}

/// [`insert`] for a file mapping: `file` is the open file, mapped from
/// offset `offset` at `start`.
pub fn insert_file(
    aspace: AddressSpace,
    start: u64,
    end: u64,
    prot: Prot,
    kind: Kind,
    file: Arc<OpenFile>,
    offset: u64,
) {
    let backing = Backing::File(file);
    insert_backed(aspace, start, end, prot, kind, backing, offset);
}

/// [`insert`] a range that maps `backing` from `offset` on.
pub fn insert_backed(
    aspace: AddressSpace,
    start: u64,
    end: u64,
    prot: Prot,
    kind: Kind,
    backing: Backing,
    offset: u64,
) {
    let backing = Some((backing, offset));
    insert_mapped(aspace, start, end, prot, kind, false, backing);
}

fn insert_mapped(
    aspace: AddressSpace,
    start: u64,
    end: u64,
    prot: Prot,
    kind: Kind,
    reserve: bool,
    file: Option<(Backing, u64)>,
) {
    let start = align_down(start);
    let end = align_up(end);
    if end <= start {
        return;
    }
    let dropped = {
        let mut spaces = SPACES.lock();
        let space = ensure_space(&mut spaces, aspace);
        let (id, file_off) = match file {
            Some((file, offset)) => {
                let id = space.next_file;
                space.next_file = id.wrapping_add(1).max(1);
                space.files.push((id, file));
                (id, offset)
            }
            None => (0, 0),
        };
        insert_in(
            &mut space.vmas,
            Vma {
                start,
                end,
                prot,
                kind,
                file: id,
                file_off,
                reserve,
                keep: space.future,
            },
        );
        space.prune()
    };
    drop(dropped);
}

fn insert_in(vmas: &mut Vec<Vma>, new: Vma) {
    let mut kept: Vec<Vma> = Vec::with_capacity(vmas.len() + 2);
    for vma in vmas.drain(..) {
        if !vma.intersects(new.start, new.end) {
            kept.push(vma);
            continue;
        }
        // Keep the parts outside the new range; the covered parts are replaced.
        if vma.start < new.start {
            kept.push(vma.clipped(vma.start, new.start));
        }
        if vma.end > new.end {
            kept.push(vma.clipped(new.end, vma.end));
        }
    }
    kept.push(new);
    kept.sort_unstable_by_key(|vma| vma.start);
    merge(kept, vmas);
}

/// [`remove_files`] without the files: the suite's cases check the pieces.
#[cfg(lazyos_tests)]
pub fn remove(aspace: AddressSpace, start: u64, end: u64) -> Vec<Vma> {
    remove_files(aspace, start, end)
        .into_iter()
        .map(|piece| piece.vma)
        .collect()
}

/// Remove `[start, end)`, splitting partially covered VMAs: the removed
/// pieces (clipped to the range), each with the file it mapped. The caller unmaps the
/// pages and then calls `mem::filemap::released` so the file's pages are
/// written back and let go.
pub fn remove_files(aspace: AddressSpace, start: u64, end: u64) -> Vec<Unmapped> {
    let start = align_down(start);
    let end = align_up(end);
    let mut removed = Vec::new();
    if end <= start {
        return removed;
    }
    let dropped = {
        let mut spaces = SPACES.lock();
        let Some(space) = find_space(&mut spaces, aspace) else {
            return removed;
        };
        let mut kept: Vec<Vma> = Vec::with_capacity(space.vmas.len() + 2);
        let old = core::mem::take(&mut space.vmas);
        for vma in old {
            if !vma.intersects(start, end) {
                kept.push(vma);
                continue;
            }
            if vma.start < start {
                kept.push(vma.clipped(vma.start, start));
            }
            if vma.end > end {
                kept.push(vma.clipped(end, vma.end));
            }
            removed.push(Unmapped {
                vma: vma.clipped(start, end),
                file: space.file(vma.file),
            });
        }
        space.vmas = kept;
        space.prune()
    };
    drop(dropped);
    removed
}

/// The VMA containing `va`, if any.
pub fn find(aspace: AddressSpace, va: u64) -> Option<Vma> {
    let spaces = SPACES.lock();
    let space = spaces.iter().find(|space| space.aspace == aspace)?;
    space.vmas.iter().copied().find(|vma| vma.contains(va))
}

/// The open file the file mapping `vma` of `aspace` maps.
pub fn file_of(aspace: AddressSpace, vma: &Vma) -> Option<Arc<OpenFile>> {
    if vma.file == 0 {
        return None;
    }
    let spaces = SPACES.lock();
    spaces
        .iter()
        .find(|space| space.aspace == aspace)?
        .file(vma.file)
}

/// The file ([`OpenFile::serial`]) and the offset in it behind `va`, when
/// `aspace` has it mapped `MAP_SHARED`. Nothing need be resident there.
pub fn shared_file_at(aspace: AddressSpace, va: u64) -> Option<(u64, u64)> {
    let spaces = SPACES.lock();
    let space = spaces.iter().find(|space| space.aspace == aspace)?;
    let vma = space.vmas.iter().find(|vma| vma.contains(va))?;
    if vma.kind != Kind::FileShared {
        return None;
    }
    Some((space.file(vma.file)?.serial(), vma.offset_at(va)))
}

/// Every file mapping of `aspace` with its file (clones of the references).
pub fn file_mappings(aspace: AddressSpace) -> Vec<Unmapped> {
    let spaces = SPACES.lock();
    let Some(space) = spaces.iter().find(|space| space.aspace == aspace) else {
        return Vec::new();
    };
    space
        .vmas
        .iter()
        .filter(|vma| vma.kind.is_file_mapping())
        .map(|vma| Unmapped {
            vma: *vma,
            file: space.file(vma.file),
        })
        .collect()
}

/// Every file mapping of every address space: its table, its range and its
/// file (write-back write-protects the shared ones, a truncation unmaps).
pub fn all_file_mappings() -> Vec<(AddressSpace, Vma, Arc<OpenFile>)> {
    let spaces = SPACES.lock();
    let mut out = Vec::new();
    for space in spaces.iter() {
        for vma in space.vmas.iter().filter(|vma| vma.kind.is_file_mapping()) {
            if let Some(file) = space.file(vma.file) {
                out.push((space.aspace, *vma, file));
            }
        }
    }
    out
}

/// Take `aspace`'s file mappings out of its VMA list (and forget the list):
/// the teardown order is "forget, release the PML4 frame, then write back",
/// so a recycled PML4 frame never meets a stale list.
pub fn take_file_mappings(aspace: AddressSpace) -> Vec<Unmapped> {
    let taken = file_mappings(aspace);
    forget(aspace);
    taken
}

/// Bytes `aspace` has reserved (the summed VMA lengths), without allocating:
/// the out-of-memory report asks while the allocator has nothing left.
pub fn mapped_bytes(aspace: AddressSpace) -> u64 {
    let spaces = SPACES.lock();
    spaces
        .iter()
        .find(|space| space.aspace == aspace)
        .map_or(0, |space| space.vmas.iter().map(|vma| vma.len()).sum())
}

/// Whether `va` lies in a VMA that does not permit writing. A page with no
/// VMA (unit tests map frames by hand) is not second-guessed. Copy-on-write
/// asks it: a private view of a memfd is mapped COW whatever its protection,
/// so that `mprotect(PROT_WRITE)` cannot reach the file's frame, and a store
/// to a read-only view must stay a fault.
pub fn forbids_write(aspace: AddressSpace, va: u64) -> bool {
    find(aspace, va).is_some_and(|vma| !vma.prot.has_write())
}

/// Every VMA intersecting `[start, end)`, clipped to the range.
pub fn find_range(aspace: AddressSpace, start: u64, end: u64) -> Vec<Vma> {
    let mut found = Vec::new();
    if end <= start {
        return found;
    }
    let spaces = SPACES.lock();
    if let Some(space) = spaces.iter().find(|space| space.aspace == aspace) {
        for vma in &space.vmas {
            if vma.intersects(start, end) {
                found.push(vma.clipped(start, end));
            }
        }
    }
    found
}

/// Set `prot` on every VMA intersecting `[start, end)`. Returns whether the
/// range covered at least one existing VMA.
pub fn protect(aspace: AddressSpace, start: u64, end: u64, prot: Prot) -> bool {
    change(aspace, start, end, |vma| vma.prot = prot)
}

/// Do `change` to what lies in `[start, end)`, splitting at the range
/// boundaries and re-merging what becomes equal. Returns whether the range
/// covered at least one existing VMA.
fn change(aspace: AddressSpace, start: u64, end: u64, change: impl Fn(&mut Vma)) -> bool {
    let start = align_down(start);
    let end = align_up(end);
    if end <= start {
        return false;
    }
    let mut spaces = SPACES.lock();
    let Some(space) = find_space(&mut spaces, aspace) else {
        return false;
    };
    let vmas = &mut space.vmas;
    let covered = vmas.iter().any(|vma| vma.intersects(start, end));
    // Split boundary VMAs so exactly the covered parts change.
    split_at(vmas, start);
    split_at(vmas, end);
    for vma in vmas.iter_mut() {
        if vma.start >= start && vma.end <= end {
            change(vma);
        }
    }
    let merged = core::mem::take(vmas);
    merge(merged, vmas);
    covered
}

/// Split the VMA containing `address` (strictly inside it) in two, so its two
/// sides can be treated as separate ranges. Returns whether a split happened.
pub fn split(aspace: AddressSpace, address: u64) -> bool {
    let address = align_down(address);
    let mut spaces = SPACES.lock();
    let Some(space) = find_space(&mut spaces, aspace) else {
        return false;
    };
    let before = space.vmas.len();
    split_at(&mut space.vmas, address);
    space.vmas.len() != before
}

/// Split the VMA containing `address` (strictly inside it) into two.
fn split_at(vmas: &mut Vec<Vma>, address: u64) {
    let Some(index) = vmas
        .iter()
        .position(|vma| vma.start < address && address < vma.end)
    else {
        return;
    };
    let original = vmas[index];
    vmas[index].end = address;
    vmas.insert(index + 1, original.clipped(address, original.end));
}

/// A snapshot of an address space's VMAs, for diagnostics and tests (the
/// iteration surface; a future `/proc/self/maps` would use this too).
#[allow(dead_code)]
pub fn list(aspace: AddressSpace) -> Vec<Vma> {
    let spaces = SPACES.lock();
    spaces
        .iter()
        .find(|space| space.aspace == aspace)
        .map(|space| space.vmas.clone())
        .unwrap_or_default()
}

/// Coalesce adjacent VMAs that share protection and purpose. `vmas` must be
/// sorted by `start`; the result is written back into `out`.
fn merge(vmas: Vec<Vma>, out: &mut Vec<Vma>) {
    out.clear();
    for vma in vmas {
        match out.last_mut() {
            Some(last)
                if last.end == vma.start
                    && last.prot == vma.prot
                    && last.kind == vma.kind
                    // A reservation is charged by its pages, anything else by
                    // its length: the two never become one range.
                    && last.reserve == vma.reserve
                    && last.keep == vma.keep
                    && last.file == vma.file
                    // The same file only merges where the offsets continue.
                    && (last.file == 0 || last.offset_at(last.end) == vma.file_off) =>
            {
                last.end = vma.end;
            }
            _ => out.push(vma),
        }
    }
}
