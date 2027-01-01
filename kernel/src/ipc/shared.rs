//! Shared buffers (issue #67).
//!
//! `docs/messenger.md` sections 2, 4 and 7.1: a shared buffer is a page-aligned
//! run of frames that can be mapped read/write into several address spaces at
//! once. The kernel keeps those frames in the `REGISTRY` keyed by the
//! `object_id` carried by `HandleKind::Buffer` handles, so a handle number
//! stays a small per-process integer and the frames outlive any single holder.
//!
//! Lifetime is reference-counted. Every handle holds one reference; every
//! in-flight message that carries the buffer holds one, taken by [`retain`]
//! when the parcel is queued and turned into the receiver's handle by
//! [`attach`] on delivery. Each registry reference and
//! each mapping holds one allocator reference per frame, so a frame returns to
//! the free pool exactly when its last reference (in flight, mapped, or held by
//! a handle) goes away.
//!
//! Mapping is per task slot: [`create`] maps the buffer into the creator and
//! [`map`] adds a mapping for the calling task. [`close`] unmaps the calling
//! task's mapping and drops its reference. Mappings never copy: every mapping
//! of a buffer points at the same physical frames, which is what makes surface
//! handoff and DMA rings copy-free (`stats().handoffs` counts deliveries done
//! that way, and the zero-copy test checks frame identity directly). Where a
//! frame cannot be mapped twice (`mem::ALIASED_MAPPINGS` false: a
//! WebAssembly program's memory is its own), a mapping is instead a copy in
//! the mapper's memory, synced with the frames at its Worker's handoffs ([`copies`]).
//!
//! A driver's `dma_alloc(SHARE_ONLY)` buffer ([`create_from_frames`]) is
//! mapped for its creator only: the kernel refuses [`map`] for any other task,
//! so a DMA target can be handed to a client without entering its address
//! space. Ordinary buffers have no flags: every mapping is read/write.
//!
//! Locking: `REGISTRY` is held while frame mapping runs (`REGISTRY` -> frame
//! allocator) and while a handle is opened (`REGISTRY` -> handle table); those
//! orders are never inverted.

use crate::mem::PAGE_SIZE;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use crate::mem::PhysAddr;
use spin::Mutex;

use crate::ipc::credentials;
use crate::ipc::handles::{self, rights, HandleKind};
use crate::mem;
use crate::mem::vma::Prot;
use crate::mem::AddressSpace;
use crate::quota::{self, Resource};
use crate::task;

mod copies;
mod dma;
mod mapping;
mod registry;
mod stats;
mod types;

#[cfg(all(lazyos_tests, target_arch = "wasm32"))]
pub use copies::made as copy_made;
#[cfg(lazyos_tests)]
pub use copies::{counts as copy_counts, is_copy};
#[cfg(target_arch = "wasm32")]
pub use copies::{pins_to_gate, sync_in, sync_out};
pub use dma::{create_from_frames, is_live, DmaOwner};
pub use mapping::map;
use mapping::map_frames;
use registry::*;
pub use stats::*;
pub use types::*;

/// Create a buffer of `size` bytes and return a `Buffer` handle in the calling
/// process.
///
/// Frames are zeroed and mapped read/write into the caller's address space on
/// a fresh virtual range; [`map`] returns that address. The creator holds one
/// reference; handles opened by receivers hold the references that [`attach`]
/// converts from in-flight messages.
pub fn create(size: u64) -> Result<u64, Error> {
    let size = round_up(size).filter(|bytes| *bytes > 0 && *bytes <= max_bytes_per_process());
    let Some(size) = size else {
        return Err(Error::BadSize);
    };
    let table = mem::active_space();
    if !copies::is_copy_space(table) {
        return create_in(table, size, None);
    }
    // The creator's copy (`copies`): its range first, with no lock held,
    // once the refusals that cost nothing to check have passed (a refused
    // create must not grow the memory).
    over_limits(&mut REGISTRY.lock(), task::current(), size)?;
    let uid = credentials::payer_of(task::current());
    if quota::check(uid, Resource::KernelMemory, size).is_err() {
        return Err(Error::UserQuota);
    }
    let va = copies::place(table, size).ok_or(Error::MapFailed)?;
    let made = create_in(table, size, Some(va));
    if made.is_err() {
        copies::give_back(table.raw(), va, size);
    }
    made
}

/// [`create`] of `size` bytes, a whole number of pages, mapped into `table`
/// (the caller's), or copied into it at `copy`.
fn create_in(table: AddressSpace, size: u64, copy: Option<u64>) -> Result<u64, Error> {
    let slot = task::current();
    let uid = credentials::payer_of(slot);
    let pages = size / PAGE_SIZE;

    let mut registry = REGISTRY.lock();
    over_limits(&mut registry, slot, size)?;
    // Per-uid aggregate (issue #103): the frames are kernel memory charged to
    // the creator's user. Charge before reserving so a refusal has nothing to
    // unwind; every later failure path releases through `release_quota`.
    if quota::charge(uid, Resource::KernelMemory, size).is_err() {
        return Err(Error::UserQuota);
    }
    {
        // Reserve the quota before allocating so a failure cannot leak it.
        let used = use_of(&mut registry, slot);
        used.bytes += size;
        used.buffers += 1;
    }
    let Some(frames) = alloc_frames(pages) else {
        release_quota(&mut registry, slot, uid, size);
        return Err(Error::OutOfMemory);
    };

    // Map the creator's view. Each mapping holds one allocator reference per
    // frame, so the allocator refcount stays `refs + mappings`. A copy holds
    // none, and is recorded once the buffer has its id.
    let mut mappings = Vec::new();
    let va = match copy {
        Some(va) => va,
        None => {
            let va = super::shared_va::alloc(pages);
            if !map_frames(table, va, &frames) {
                // Every frame's allocation reference goes back.
                free_frames(&frames);
                release_quota(&mut registry, slot, uid, size);
                return Err(Error::MapFailed);
            }
            mappings.push(Mapping {
                slot,
                table: table.raw(),
                va,
            });
            va
        }
    };

    let object_id = NEXT_BUFFER_ID.fetch_add(1, Ordering::Relaxed);
    let handle = match handles::open(HandleKind::Buffer, rights::ALL, object_id) {
        Ok(handle) => handle,
        Err(error) => {
            // Undo the creator's mapping (if any), then the would-be registry
            // reference's allocator references.
            for mapping in &mappings {
                unmap_mapping(&mut registry.copies, mapping, size);
            }
            free_frames(&frames);
            release_quota(&mut registry, slot, uid, size);
            return Err(from_handles(error));
        }
    };
    if copy.is_some() {
        let frames = frames.clone();
        registry
            .copies
            .add(object_id, table.raw(), va, size, frames);
        mappings.push(Mapping {
            slot,
            table: table.raw(),
            va,
        });
    }
    registry.buffers.push(Buffer {
        object_id,
        owner: slot,
        payer: uid,
        size,
        share_only: false,
        frames,
        refs: 1,
        mappings,
        dma: None,
    });
    Ok(handle)
}

/// Whether `slot` may hold one more buffer of `size` bytes: the registry
/// and its own quota.
fn over_limits(registry: &mut Registry, slot: usize, size: u64) -> Result<(), Error> {
    if registry.buffers.len() >= MAX_BUFFERS {
        return Err(Error::RegistryFull);
    }
    let used = use_of(registry, slot);
    if used.buffers + 1 > MAX_BUFFERS_PER_PROCESS
        || used.bytes.saturating_add(size) > max_bytes_per_process()
    {
        return Err(Error::Quota);
    }
    Ok(())
}

/// Close a buffer handle held by the calling task.
///
/// Closing unmaps this task's mapping, drops one reference, and frees the
/// frames when the last reference (another task's handle, or an in-flight
/// message) goes away.
pub fn close(handle: u64) -> Result<(), Error> {
    close_for(task::current(), handle, true, None)
}

/// [`close`] for a DMA buffer the device was never told about (a failed
/// `dma_alloc`): dropping the last reference then needs no device quiesce.
pub fn close_unseen(handle: u64) -> Result<(), Error> {
    close_impl(task::current(), handle, true, false, None)
}

/// [`close`] for a handle in `slot`'s table.
///
/// `unmap` says whether the slot's mapping may be unmapped now. Task teardown
/// passes `false` when another live task still shares the address space (a
/// `CLONE_VM` sibling): the mapping stays installed, and [`teardown_task`]
/// removes it (without releasing any frame reference a second time -- this
/// call already released the handle's own reference) once the last sharer
/// goes. `table` is the slot's address space when the caller knows it (task
/// teardown, after the slot left the task table); else it is looked up.
fn close_for(
    slot: usize,
    handle: u64,
    unmap: bool,
    table: Option<AddressSpace>,
) -> Result<(), Error> {
    close_impl(slot, handle, unmap, true, table)
}

fn close_impl(
    slot: usize,
    handle: u64,
    unmap: bool,
    seen: bool,
    table: Option<AddressSpace>,
) -> Result<(), Error> {
    let entry = handles::get_for_task(slot, handle).map_err(from_handles)?;
    if entry.kind != HandleKind::Buffer {
        return Err(Error::WrongKind);
    }
    let object_id = entry.object_id;
    handles::close_for_task(slot, handle).map_err(from_handles)?;
    // Taken before the registry's lock (the task table's is not nested in it).
    let table = table.or_else(|| task::aspace_of(slot));
    let mut registry = REGISTRY.lock();
    let Some(index) = registry
        .buffers
        .iter()
        .position(|buffer| buffer.object_id == object_id)
    else {
        return Ok(());
    };
    let quarantined = before_last_drop(&registry.buffers[index], Some(slot), seen);
    if let (true, Some(table)) = (unmap, table) {
        let Registry {
            buffers, copies, ..
        } = &mut *registry;
        unmap_slot(copies, &mut buffers[index], slot, table.raw());
    }
    let buffer = &mut registry.buffers[index];
    // Drop this handle's references: its allocator reference per frame (kept
    // when the run is quarantined), then its place in the registry count.
    if !quarantined {
        free_frames(&buffer.frames);
    }
    buffer.refs = buffer.refs.saturating_sub(1);
    if buffer.refs == 0 {
        destroy_buffer(&mut registry, index, false, quarantined);
    }
    Ok(())
}

/// Close whichever handle in `slot` names buffer `object_id`, if any (issue
/// #241). Device teardown knows its DMA buffers by object id, not by a handle
/// number that may have been moved away or reused, so it closes by identity.
/// Returns whether a handle was closed. `table` is the slot's address space
/// as the caller knows it: a dying task's has already left the task table,
/// and its mapping is found by it.
pub fn close_owned_for_task(slot: usize, object_id: u64, unmap: bool, table: AddressSpace) -> bool {
    for (handle, entry) in handles::entries_for_task(slot) {
        if entry.kind == HandleKind::Buffer && entry.object_id == object_id {
            let _ = close_for(slot, handle, unmap, Some(table));
            return true;
        }
    }
    false
}

/// Close every buffer handle a reclaimed task slot still holds, then drop the
/// mappings and accounting that belonged to its address space.
///
/// `table` is the slot's PML4 and `table_shared` says whether another live
/// task still uses it. Called *before* the address space is freed: a mapping
/// left in the registry would otherwise be unmapped later through a freed (and
/// possibly reused) page-table frame, and the frames it references would be
/// released twice.
pub fn teardown_task(slot: usize, table: AddressSpace, table_shared: bool) {
    for (handle, entry) in handles::entries_for_task(slot) {
        if entry.kind == HandleKind::Buffer {
            let _ = close_for(slot, handle, !table_shared, Some(table));
        }
    }
    let mut registry = REGISTRY.lock();
    registry.uses.retain(|used| used.slot != slot);
    if table_shared {
        return;
    }
    // Last user of the address space: remove every mapping still recorded
    // against `table`. Its frame references were already released above, by
    // the `close_for(slot, handle, false)` call that ran while this slot's own
    // handles were still open (`unmap = false` deferred only the *mapping*
    // removal, not the reference release), so `unmap_mapping` here only tears
    // down the mapping itself and cannot double-release or leak a frame
    // reference.
    unmap_table(&mut registry, table);
}

/// Remove every buffer mapping recorded against `table`, which is about to
/// be freed while the handles that made them stay open: the table `execve`
/// replaced. Their handles keep their frame references and close later
/// without a mapping to undo, instead of unmapping through a freed (and
/// possibly reused) page-table frame.
pub fn forget_table(table: AddressSpace) {
    unmap_table(&mut REGISTRY.lock(), table);
}

fn unmap_table(registry: &mut Registry, table: AddressSpace) {
    let Registry {
        buffers, copies, ..
    } = registry;
    for buffer in buffers.iter_mut() {
        while let Some(at) = buffer.mappings.iter().position(|m| m.table == table.raw()) {
            let mapping = buffer.mappings.remove(at);
            unmap_mapping(copies, &mapping, buffer.size);
        }
    }
    if !mem::ALIASED_MAPPINGS {
        copies.forget_space(table.raw());
    }
}

/// Take the message reference for a buffer a queued parcel shares: the
/// sender keeps its own handle and mapping, and this reference lives until
/// [`attach`] turns it into the receiver's handle (or the message is
/// dropped, [`release`]).
pub fn retain(object_id: u64) -> Result<(), Error> {
    let mut registry = REGISTRY.lock();
    let Some(buffer) = registry
        .buffers
        .iter_mut()
        .find(|buffer| buffer.object_id == object_id)
    else {
        return Err(Error::NotFound);
    };
    if !share_frames(&buffer.frames) {
        return Err(Error::NotFound);
    }
    buffer.refs += 1;
    Ok(())
}

/// Drop a queued message's reference to a buffer (queue cleared, peer died,
/// or delivery failed before the handle was installed).
pub fn release(object_id: u64) {
    let mut registry = REGISTRY.lock();
    let Some(index) = registry
        .buffers
        .iter()
        .position(|buffer| buffer.object_id == object_id)
    else {
        return;
    };
    let quarantined = before_last_drop(&registry.buffers[index], None, true);
    let buffer = &mut registry.buffers[index];
    if !quarantined {
        free_frames(&buffer.frames);
    }
    buffer.refs = buffer.refs.saturating_sub(1);
    if buffer.refs == 0 {
        destroy_buffer(&mut registry, index, false, quarantined);
    }
}

/// Install a delivered buffer into the calling (receiving) task's handle
/// table, converting the message's in-flight reference into the new handle.
/// No data is copied, so the handoff counter advances.
pub fn attach(object_id: u64, rights: u32) -> Result<u64, Error> {
    let mut registry = REGISTRY.lock();
    if !registry
        .buffers
        .iter()
        .any(|buffer| buffer.object_id == object_id)
    {
        return Err(Error::NotFound);
    }
    registry.handoffs += 1;
    handles::open(HandleKind::Buffer, rights, object_id).map_err(from_handles)
}

/// Live state of the buffer `handle` names.
pub fn info(handle: u64) -> Result<BufferInfo, Error> {
    let object_id = object_of(handle, 0)?;
    let registry = REGISTRY.lock();
    let Some(buffer) = registry
        .buffers
        .iter()
        .find(|buffer| buffer.object_id == object_id)
    else {
        return Err(Error::NotFound);
    };
    Ok(BufferInfo {
        size: buffer.size,
        dma: buffer.dma.is_some(),
        frames: buffer.frames.len() as u64,
        refs: buffer.refs,
        mappings: buffer.mappings.len() as u64,
    })
}

/// Test-harness hooks (issue #62), compiled only with `LAZYOS_TESTS=1`.
#[cfg(lazyos_tests)]
pub mod harness {
    use super::*;

    /// The backing frames of the buffer `handle` names, for tests that check
    /// contiguity, zeroing and frame identity (issue #241).
    pub fn frames(handle: u64) -> Result<Vec<PhysAddr>, Error> {
        let object_id = object_of(handle, 0)?;
        let registry = REGISTRY.lock();
        registry
            .buffers
            .iter()
            .find(|buffer| buffer.object_id == object_id)
            .map(|buffer| buffer.frames.clone())
            .ok_or(Error::NotFound)
    }

    /// Where task `slot` maps buffer `object_id`: its table and address.
    pub fn mapping_of(slot: usize, object_id: u64) -> Option<(AddressSpace, u64)> {
        // Before the registry's lock, as `close_impl`.
        let table = crate::task::aspace_of(slot)?.raw();
        let registry = REGISTRY.lock();
        let buffer = registry.buffers.iter().find(|b| b.object_id == object_id)?;
        let mapping = buffer
            .mappings
            .iter()
            .find(|m| m.slot == slot && m.table == table)?;
        Some((AddressSpace::from_raw(mapping.table), mapping.va))
    }

    /// The word at byte `offset` of buffer `object_id`'s own bytes (its
    /// frames, whatever a mapper's copy holds).
    pub fn word(object_id: u64, offset: u64) -> Option<u64> {
        let registry = REGISTRY.lock();
        let buffer = registry.buffers.iter().find(|b| b.object_id == object_id)?;
        let frame = *buffer
            .frames
            .get(usize::try_from(offset / PAGE_SIZE).ok()?)?;
        let within = offset % PAGE_SIZE;
        if within > PAGE_SIZE - 8 {
            return None;
        }
        let at = PhysAddr::new(frame.as_u64() + within);
        // SAFETY: eight bytes inside a frame the buffer's references hold
        // while `REGISTRY` is.
        Some(unsafe { core::ptr::read_unaligned(mem::phys_view(at, 8).cast::<u64>()) })
    }

    /// Hand task `slot` a handle to buffer `object_id`, as a delivered
    /// message would (a reference taken, then opened in its table).
    pub fn give(object_id: u64, slot: usize) -> Result<u64, Error> {
        retain(object_id)?;
        let opened = handles::open_for_task(slot, HandleKind::Buffer, rights::ALL, object_id);
        opened.map_err(|error| {
            release(object_id);
            from_handles(error)
        })
    }
}
