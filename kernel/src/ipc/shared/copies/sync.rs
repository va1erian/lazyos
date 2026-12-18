//! Keeping copies exact at their Worker's handoffs (see `copies`): a push
//! makes what a copy holds the buffer's bytes and marks every other copy of
//! a buffer that changed stale; a pull fills a stale copy from the frames.
//! Each copy is one host call (`host::user_sync`), which compares and copies
//! page by page between the program's memory and the kernel's frames.
//!
//! Both run under the registry's lock with the mask closed: the host call
//! has no poll point, and nothing else can want the lock meanwhile (one
//! Worker runs kernel code, and the deadline timer asks [`pins_to_gate`],
//! which takes no lock), so no frame list is cloned and nothing allocates.

use super::*;
use crate::platform::host;

/// What a push or a pull found to do.
fn sync_copy(copy: &Replica, frames: &[PhysAddr], push: bool) -> bool {
    let Some(first) = frames.first() else {
        return false;
    };
    // The kernel's view of a frame is its address plus one offset
    // (`mem::phys_view`), the same for every frame.
    let offset = (mem::phys_view(*first, PAGE_SIZE as usize) as u64).wrapping_sub(first.as_u64());
    match host::user_sync(copy.va, frames, offset, push) {
        Some(changed) => changed,
        // The range is the program's own, placed by `place` in a memory
        // that never shrinks: a refusal is a kernel bug.
        None => panic!("a buffer copy at {:#x} left its program's memory", copy.va),
    }
}

/// The frames of buffer `object`.
fn frames_of(buffers: &[Buffer], object: u64) -> Option<&[PhysAddr]> {
    buffers
        .iter()
        .find(|buffer| buffer.object_id == object)
        .map(|buffer| &buffer.frames[..])
}

/// Mark every copy of `object` but the one at `index` stale.
fn mark_others(live: &mut [Replica], index: usize, object: u64) {
    for (at, copy) in live.iter_mut().enumerate() {
        if at != index && copy.object == object {
            copy.stale = true;
            stale_flag(copy.slot).store(true, Ordering::Relaxed);
        }
    }
}

/// Whether copies may be synced here: the mask closed (no tick may be
/// taken under the registry's lock, a spin lock: it would hand the CPU to a
/// Worker that wants it), on the Worker of `space`'s program.
fn may_sync(space: AddressSpace) -> bool {
    assert!(
        !crate::arch::irq::enabled(),
        "buffer copies synced with the mask open"
    );
    crate::arch::aspace::runs_here(space)
}

/// The Worker of task `slot`, whose program's memory is `space`, gives the
/// CPU away (it parks in the kernel, or its program ended): what its copies
/// hold is the buffers' bytes from now on.
pub fn sync_out(slot: usize, space: AddressSpace) {
    if held(slot).load(Ordering::Relaxed) == 0 || !may_sync(space) {
        return;
    }
    let mut guard = REGISTRY.lock();
    let Registry {
        buffers, copies, ..
    } = &mut *guard;
    for index in 0..copies.live.len() {
        let copy = &copies.live[index];
        // A stale copy holds nothing its program wrote: it never took the
        // bytes it would overwrite.
        if copy.table != space.raw() || copy.stale {
            continue;
        }
        let Some(frames) = frames_of(buffers, copy.object) else {
            continue;
        };
        if sync_copy(copy, frames, true) {
            let object = copy.object;
            mark_others(&mut copies.live, index, object);
        }
    }
}

/// The Worker of task `slot` takes the CPU back, or its program returns to
/// its code from a call: its copies of buffers another mapper changed (or
/// never filled) take the buffers' bytes now.
pub fn sync_in(slot: usize, space: AddressSpace) {
    let flag = stale_flag(slot);
    if !flag.load(Ordering::Relaxed) || !may_sync(space) {
        return;
    }
    let mut guard = REGISTRY.lock();
    let Registry {
        buffers, copies, ..
    } = &mut *guard;
    flag.store(false, Ordering::Relaxed);
    for copy in copies.live.iter_mut() {
        if copy.table != space.raw() || !copy.stale {
            continue;
        }
        copy.stale = false;
        if let Some(frames) = frames_of(buffers, copy.object) {
            sync_copy(copy, frames, false);
        }
    }
}

/// The copy at `index` is closing (`Copies::release`, under the registry's
/// lock): if its program runs on this Worker, what it holds is the
/// buffer's (`frames`) now.
pub(super) fn settle_closing(copies: &mut Copies, index: usize, frames: &[PhysAddr]) {
    let copy = &copies.live[index];
    let space = AddressSpace::from_raw(copy.table);
    if copy.stale || crate::arch::irq::enabled() || !crate::arch::aspace::runs_here(space) {
        return;
    }
    if sync_copy(copy, frames, true) {
        let object = copy.object;
        mark_others(&mut copies.live, index, object);
    }
}

/// Whether the program of task `slot` must leave the CPU only inside the
/// kernel (`arch::wasm::preempt`): it holds a copy.
pub fn pins_to_gate(slot: usize) -> bool {
    HELD.get(slot)
        .is_some_and(|word| word.load(Ordering::Relaxed) != 0)
}
