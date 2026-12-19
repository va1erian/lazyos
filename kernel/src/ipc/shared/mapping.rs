//! Mapping a buffer into the calling task: its frames into its table, or,
//! where frames cannot be mapped twice, a copy into its memory (`copies`).

use super::*;
use crate::mem::PAGE_SIZE;

/// Map the buffer `handle` names into the calling task and return its address.
///
/// The mapping is idempotent per task: a second call returns the recorded
/// address. A share-only DMA buffer is refused for every task except the
/// creator (whose mapping creation already installed), so a received handle
/// can never be mapped by a client.
pub fn map(handle: u64) -> Result<u64, Error> {
    let object_id = object_of(handle, rights::CALL)?;
    let table = mem::active_space();
    if copies::is_copy_space(table) {
        return map_copy(table, object_id);
    }
    let slot = task::current();
    let mut registry = REGISTRY.lock();
    let size = match mappable(&mut registry, object_id, slot, table)? {
        Ok(mapping) => return Ok(mapping.va),
        Err(size) => size,
    };
    // Where frames cannot be mapped twice, a buffer is copies or frames,
    // never both: a frame mapping beside copies would write the frames
    // behind them (`copies`), and the next push would undo it.
    if !mem::ALIASED_MAPPINGS && registry.copies.has_copy_of(object_id) {
        return Err(Error::MapFailed);
    }
    let Some(buffer) = find_mut(&mut registry, object_id) else {
        return Err(Error::NotFound);
    };
    let va = crate::ipc::shared_va::alloc(size / PAGE_SIZE);
    if !map_frames(table, va, &buffer.frames) {
        return Err(Error::MapFailed);
    }
    buffer.mappings.push(Mapping {
        slot,
        table: table.raw(),
        va,
    });
    Ok(va)
}

/// [`map`] where the mapping is a copy (`copies`): the range is placed with
/// no lock held, then recorded, and filled before the caller's program runs
/// again.
fn map_copy(table: AddressSpace, object_id: u64) -> Result<u64, Error> {
    let slot = task::current();
    let size = {
        let mut registry = REGISTRY.lock();
        let size = match mappable(&mut registry, object_id, slot, table)? {
            Ok(mapping) => return Ok(mapping.va),
            Err(size) => size,
        };
        // Copies or frames, never both (see `map`).
        if frames_mapped(&mut registry, object_id) {
            return Err(Error::MapFailed);
        }
        size
    };
    let va = copies::place(table, size).ok_or(Error::MapFailed)?;
    let mut guard = REGISTRY.lock();
    let registry = &mut *guard;
    // The caller holds a handle, so the buffer is still there.
    let Some(buffer) = find_mut(registry, object_id) else {
        registry.copies.give_back(table.raw(), va, size);
        return Err(Error::NotFound);
    };
    buffer.mappings.push(Mapping {
        slot,
        table: table.raw(),
        va,
    });
    let frames = buffer.frames.clone();
    registry
        .copies
        .add(object_id, table.raw(), va, size, frames);
    Ok(va)
}

/// Whether `slot` may map buffer `object_id` in `table`: its mapping when
/// it has one (mapping is idempotent per task), else `Err(size)`, the bytes
/// a new one takes. A share-only DMA buffer is refused. The table must
/// match as well as the slot: a thread's mapping outlives it while its
/// siblings live, and a new task in its slot (another process) maps anew.
fn mappable(
    registry: &mut Registry,
    object_id: u64,
    slot: usize,
    table: AddressSpace,
) -> Result<Result<Mapping, u64>, Error> {
    let buffer = find_mut(registry, object_id).ok_or(Error::NotFound)?;
    let own = |mapping: &&Mapping| mapping.slot == slot && mapping.table == table.raw();
    if let Some(mapping) = buffer.mappings.iter().find(own) {
        return Ok(Ok(*mapping));
    }
    if buffer.share_only {
        return Err(Error::ShareOnly);
    }
    Ok(Err(buffer.size))
}

/// Whether buffer `object_id` is mapped as frames anywhere (a mapping that
/// is no copy).
fn frames_mapped(registry: &mut Registry, object_id: u64) -> bool {
    let Registry {
        buffers, copies, ..
    } = registry;
    buffers
        .iter()
        .find(|buffer| buffer.object_id == object_id)
        .is_some_and(|buffer| {
            buffer
                .mappings
                .iter()
                .any(|mapping| !copies.is_copy_at(mapping.table, mapping.va))
        })
}

/// The registry's buffer `object_id`.
fn find_mut(registry: &mut Registry, object_id: u64) -> Option<&mut Buffer> {
    registry
        .buffers
        .iter_mut()
        .find(|buffer| buffer.object_id == object_id)
}

/// Map `frames` at `va` of `table`, each mapping taking a reference to its
/// frame; on a failure the pages mapped so far are undone and the range
/// recycled.
pub(super) fn map_frames(table: AddressSpace, va: u64, frames: &[PhysAddr]) -> bool {
    let pages = frames.len() as u64;
    for (index, frame) in frames.iter().enumerate() {
        let at = va + index as u64 * PAGE_SIZE;
        if !mem::share_frame(*frame) {
            discard_range(table, va, at, pages);
            return false;
        }
        if !mem::map_page_in(table, at, map_leaf(*frame, mem::aspace::Kind::Anon)) {
            // Undo this frame's share and the pages mapped before it.
            mem::free_frame(*frame);
            discard_range(table, va, at, pages);
            return false;
        }
    }
    true
}
