//! `mmap` of a regular file (and `msync`): the cases of `mmap(fd)` whose
//! pages come from a file's page cache (`fs::openfile::pagecache`).
//!
//! Nothing is mapped when `mmap` returns: the VMA records the open file and
//! the offset, and `mem::filemap` fills in pages as they are touched.
//!
//! * `MAP_PRIVATE` is charged to the mapper like anonymous memory (its first
//!   store takes a private copy) and shows file changes it has not copied.
//! * `MAP_SHARED` maps the cache frames themselves: stores are seen by every
//!   mapper and by `read`, and reach the file at `msync`, `munmap`, exit,
//!   `fsync` or the periodic flush. It is charged to the mapper like
//!   `MAP_SHARED | MAP_ANONYMOUS`.
//! * a snapshot descriptor (`/proc` files, devices) has no pages to share: a
//!   private mapping copies it eagerly, a shared one is `ENODEV`.
//!
//! A mapping past the end of the file is allowed; touching a page wholly
//! past the end is a fault (`SIGSEGV`, where Linux raises `SIGBUS`), and a
//! file that shrinks under a mapping behaves the same way for new faults;
//! pages already mapped stay readable until unmapped.

use alloc::sync::Arc;

use crate::fs::openfile::OpenFile;
use crate::mem::vma::{self, Kind, Prot};
use crate::quota::{self, Resource};
use crate::task::{self, Fd};

use super::errno::{err, EACCES, EBADF, EINVAL, ENODEV, ENOMEM, EOVERFLOW};
use super::mem::Mapping;
use crate::mem::AddressSpace;
use crate::mem::PAGE_SIZE;

/// What [`unmap_vmas`] took out of an address space.
pub(super) struct Gone {
    /// The removed pieces, clipped to the range.
    pub(super) vmas: alloc::vec::Vec<vma::Vma>,
    /// The user-memory quota they held: a piece's length, or for a
    /// reservation ([`vma::Vma::reserve`]) the pages that were resident in it
    /// (a memfd mapping's pages are the memfd's: no charge).
    pub(super) charged: u64,
}

/// The quota `vma` holds in `table`, counted before its pages are unmapped.
/// Stacks hold none: the loaders map them uncharged.
pub(super) fn held(table: AddressSpace, vma: &vma::Vma) -> u64 {
    if matches!(vma.kind, Kind::Shared | Kind::FileImage | Kind::Stack) {
        0
    } else if vma.reserve {
        crate::mem::resident_pages(table, vma.start, vma.end) * PAGE_SIZE
    } else {
        vma.len()
    }
}

/// Take `[start, end)` out of the VMAs and the page tables, and let go of
/// the file pages its file mappings held. Returns the removed pieces and what
/// they were charged. A range with no VMA is left alone unless `always`
/// (`MAP_FIXED` clears pages the VMAs do not know).
pub(super) fn unmap_vmas(table: AddressSpace, start: u64, end: u64, always: bool) -> Gone {
    let pieces = vma::remove_files(table, start, end);
    let charged = pieces.iter().map(|piece| held(table, &piece.vma)).sum();
    if always || !pieces.is_empty() {
        crate::mem::unmap_range(table, start, end);
    }
    let vmas = pieces.iter().map(|piece| piece.vma).collect();
    crate::mem::filemap::released(pieces, true);
    Gone { vmas, charged }
}

/// Empty `[start, end)` for what is to be mapped there, and give what it was
/// charged. `always` is [`unmap_vmas`]'s.
///
/// Changes of a file's pages are written back, and another thread can map
/// something there while this one waits for the disk. Its pages would go on
/// under the new mapping's rights, so the range is looked at again. Nothing
/// waits between the last look and the caller.
pub(super) fn make_way(table: AddressSpace, start: u64, end: u64, always: bool) -> u64 {
    let mut charged = unmap_vmas(table, start, end, always).charged;
    while !vma::find_range(table, start, end).is_empty() {
        charged += unmap_vmas(table, start, end, false).charged;
    }
    charged
}

const MS_ASYNC: u64 = 1;
const MS_INVALIDATE: u64 = 2;
const MS_SYNC: u64 = 4;

/// `mmap(fd, offset)` of a descriptor that is not a memfd.
pub(super) fn map_fd(spec: &Mapping, fd: u64, offset: u64, shared: bool) -> u64 {
    match task::fd_clone(fd as usize) {
        Some(Fd::Vfs { ref file }) => map_file(spec, Arc::clone(file), offset, shared),
        Some(Fd::File { .. }) if !shared => map_snapshot(spec, fd, offset),
        None => err(EBADF),
        Some(_) => err(ENODEV),
    }
}

/// Check what every file mapping needs of `offset` and `len`.
fn check_range(spec: &Mapping, offset: u64) -> Result<(), u64> {
    if offset & (PAGE_SIZE - 1) != 0 || (offset as i64) < 0 {
        return Err(err(EINVAL));
    }
    let len = spec.end - spec.base;
    if offset.checked_add(len).is_none_or(|end| (end as i64) < 0) {
        return Err(err(EOVERFLOW));
    }
    Ok(())
}

/// A file mapping: a VMA that names `file`, demand-faulted.
fn map_file(spec: &Mapping, file: Arc<OpenFile>, offset: u64, shared: bool) -> u64 {
    if let Err(code) = check_range(spec, offset) {
        return code;
    }
    // Linux: the file must be open for reading, and a shared writable
    // mapping needs it open for writing and not append-only.
    if !file.readable() {
        return err(EACCES);
    }
    if shared && spec.prot.has_write() && (!file.writable() || file.append()) {
        return err(EACCES);
    }
    let len = spec.end - spec.base;
    if quota::charge_for_slot(task::current(), Resource::UserMemory, len).is_err() {
        return err(ENOMEM);
    }
    let table = spec.table;
    let mut replaced = 0u64;
    if spec.fixed {
        replaced = make_way(table, spec.base, spec.end, true);
    }
    let kind = if shared {
        Kind::FileShared
    } else {
        Kind::FilePrivate
    };
    vma::insert_file(table, spec.base, spec.end, spec.prot, kind, file, offset);
    if !spec.fixed {
        task::set_mmap_next(spec.end);
    }
    if replaced > 0 {
        quota::release_for_slot(task::current(), Resource::UserMemory, replaced);
    }
    spec.base
}

/// A private mapping of a snapshot descriptor: its bytes copied into
/// anonymous pages now (the snapshot is a heap copy with no pages to share).
fn map_snapshot(spec: &Mapping, fd: u64, offset: u64) -> u64 {
    if let Err(code) = check_range(spec, offset) {
        return code;
    }
    let len = spec.end - spec.base;
    if len / PAGE_SIZE > crate::mem::frame_stats().free as u64 {
        return err(ENOMEM);
    }
    if quota::charge_for_slot(task::current(), Resource::UserMemory, len).is_err() {
        return err(ENOMEM);
    }
    let table = spec.table;
    let mut replaced = 0u64;
    if spec.fixed {
        replaced = make_way(table, spec.base, spec.end, true);
    }
    let mut va = spec.base;
    while va < spec.end {
        if !fill_snapshot_page(table, fd, va, offset + (va - spec.base), spec.prot) {
            crate::mem::unmap_range(table, spec.base, va);
            quota::release_for_slot(task::current(), Resource::UserMemory, len + replaced);
            return err(ENOMEM);
        }
        va += PAGE_SIZE;
    }
    vma::insert(table, spec.base, spec.end, spec.prot, Kind::Anon);
    if !spec.fixed {
        task::set_mmap_next(spec.end);
    }
    if replaced > 0 {
        quota::release_for_slot(task::current(), Resource::UserMemory, replaced);
    }
    spec.base
}

/// Map one zeroed page at `va` holding the snapshot's bytes at `offset`.
fn fill_snapshot_page(table: AddressSpace, fd: u64, va: u64, offset: u64, prot: vma::Prot) -> bool {
    let Some(frame) = crate::mem::alloc_zeroed_frame() else {
        return false;
    };
    if let Some(bytes) = task::fd_peek_at(fd as usize, offset, PAGE_SIZE as usize) {
        crate::fs::openfile::pagecache::copy_to_frame(frame.as_u64(), 0, &bytes);
    }
    if crate::mem::map_page_in(
        table,
        va,
        crate::mem::user_leaf(frame, prot, crate::mem::aspace::Kind::Anon),
    ) {
        true
    } else {
        crate::mem::free_frame(frame);
        false
    }
}

/// `mprotect` on a shared file mapping gains write access: the open file
/// must allow it (`EACCES` otherwise), and a System V segment must have been
/// attached for writing. The pages themselves become writable,
/// and dirty, through their write-protection fault.
pub(super) fn protect_shared(
    table: AddressSpace,
    start: u64,
    end: u64,
    prot: Prot,
) -> Result<(), u64> {
    if !prot.has_write() {
        return Ok(());
    }
    for piece in vma::find_range(table, start, end) {
        if !vma::segment_may_write(table, &piece) {
            return Err(err(EACCES));
        }
        if piece.kind != Kind::FileShared || piece.prot.has_write() {
            continue;
        }
        match vma::file_of(table, &piece) {
            Some(file) if file.writable() && !file.append() => {}
            _ => return Err(err(EACCES)),
        }
    }
    Ok(())
}

/// `mprotect` gives a program's shared text (`Kind::FileImage`, charged to
/// no one) write access: from now on its pages may become private copies, so
/// the pieces are charged like a `MAP_PRIVATE` file mapping and
/// [`convert_image`] turns them into one. Returns the pieces (nothing is
/// charged when it fails with `ENOMEM`).
pub(super) fn charge_image_writes(
    table: AddressSpace,
    start: u64,
    end: u64,
    prot: Prot,
) -> Result<alloc::vec::Vec<vma::Vma>, u64> {
    let mut pieces = alloc::vec::Vec::new();
    if !prot.has_write() {
        return Ok(pieces);
    }
    for piece in vma::find_range(table, start, end) {
        if piece.kind != Kind::FileImage || piece.prot.has_write() {
            continue;
        }
        if quota::charge_for_slot(task::current(), Resource::UserMemory, piece.len()).is_err() {
            refund_image_writes(&pieces);
            return Err(err(ENOMEM));
        }
        pieces.push(piece);
    }
    Ok(pieces)
}

/// Give back what [`charge_image_writes`] took (the `mprotect` failed).
pub(super) fn refund_image_writes(pieces: &[vma::Vma]) {
    for piece in pieces {
        quota::release_for_slot(task::current(), Resource::UserMemory, piece.len());
    }
}

/// After `mprotect` of the `pieces` [`charge_image_writes`] charged: they are
/// private file mappings now, which `munmap` gives the charge back for.
pub(super) fn convert_image(table: AddressSpace, pieces: &[vma::Vma], prot: Prot) {
    for piece in pieces {
        if let Some(file) = vma::file_of(table, piece) {
            vma::insert_file(
                table,
                piece.start,
                piece.end,
                prot,
                Kind::FilePrivate,
                file,
                piece.file_off,
            );
            vma::set_keep(table, piece.start, piece.end, piece.keep);
        }
    }
}

/// `msync(addr, len, flags)`: write the dirty pages of shared file mappings
/// in the range to their files (and, for `MS_SYNC`, the files to the disk).
/// Mappings always agree with the file, so `MS_INVALIDATE` has nothing to do;
/// for locked memory it is refused, as on Linux.
pub(super) fn sys_msync(addr: u64, len: u64, flags: u64) -> u64 {
    let valid = MS_ASYNC | MS_INVALIDATE | MS_SYNC;
    if addr & (PAGE_SIZE - 1) != 0 || flags & !valid != 0 {
        return err(EINVAL);
    }
    if flags & MS_ASYNC != 0 && flags & MS_SYNC != 0 {
        return err(EINVAL);
    }
    let Some(end) = addr
        .checked_add(len)
        .and_then(|end| end.checked_add(PAGE_SIZE - 1))
    else {
        return err(ENOMEM);
    };
    let end = end & !(PAGE_SIZE - 1);
    let table = crate::mem::active_space();
    let pieces = vma::find_range(table, addr, end);
    // The whole range must be mapped.
    let mut covered = addr;
    let mut sorted = pieces.clone();
    sorted.sort_unstable_by_key(|piece| piece.start);
    for piece in &sorted {
        if piece.start > covered {
            break;
        }
        covered = covered.max(piece.end);
    }
    if covered < end {
        return err(ENOMEM);
    }
    let locked = pieces.iter().any(|piece| piece.keep != vma::Keep::Plain);
    if flags & MS_INVALIDATE != 0 && locked {
        return err(super::errno::EBUSY);
    }
    let mut failed = false;
    for piece in pieces.iter().filter(|piece| piece.kind == Kind::FileShared) {
        let Some(file) = vma::file_of(table, piece) else {
            continue;
        };
        let first = piece.file_off / PAGE_SIZE;
        let last = first + (piece.end - piece.start) / PAGE_SIZE - 1;
        let done =
            file.writeback(first, last).is_ok() && (flags & MS_SYNC == 0 || file.flush().is_ok());
        failed |= !done;
    }
    if failed {
        return err(super::errno::EIO);
    }
    0
}
