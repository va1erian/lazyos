//! Keeping copies exact at their Worker's handoffs (see `copies`): a push
//! makes what a copy holds the buffer's bytes and marks every other copy of
//! a buffer that changed stale; a pull fills a stale copy from the frames.
//! Each copy is one host call (`host::user_sync`), which compares and copies
//! page by page between the program's memory and the kernel's frames.
//!
//! A sync is one pass under the registry's lock with the mask closed: the
//! host call has no poll point, and nothing else can want the lock
//! meanwhile (one Worker runs kernel code, and the deadline timer asks
//! [`pins_to_gate`], which takes no lock), so no frame list is cloned and
//! nothing allocates. The stretch with interrupts off is bounded by the
//! bytes this Worker's copies hold (one host call per copy); no poll point
//! between copies would help, since no syscall's span is open at a handoff
//! and a web poll window takes no interrupt (see the plan's Left list).

use super::*;
use crate::platform::host;

/// Sync the pages at `va` of this Worker's program with `frames`: whether
/// a pushed page differed.
fn sync_pages(va: u64, frames: &[PhysAddr], push: bool) -> bool {
    let Some(first) = frames.first() else {
        return false;
    };
    // The kernel's view of a frame is its address plus one offset
    // (`mem::phys_view`), the same for every frame.
    let offset = (mem::phys_view(*first, PAGE_SIZE as usize) as u64).wrapping_sub(first.as_u64());
    match host::user_sync(va, frames, offset, push) {
        Some(changed) => changed,
        // The range is the program's own, placed by `place` in a memory
        // that never shrinks: a refusal is a kernel bug.
        None => panic!("a buffer copy at {va:#x} left its program's memory"),
    }
}

/// Sync, in one pass under the registry's lock, every live copy `wanted`
/// picks (it may update the record), pushing or pulling; a push that
/// changed a page marks the buffer's other copies stale.
fn sync_all(push: bool, wanted: impl Fn(&mut Replica) -> bool) {
    let mut guard = REGISTRY.lock();
    let Registry {
        buffers, copies, ..
    } = &mut *guard;
    for index in 0..copies.live.len() {
        let copy = &mut copies.live[index];
        if !wanted(copy) {
            continue;
        }
        let (va, object) = (copy.va, copy.object);
        let Some(frames) = frames_of(buffers, object) else {
            continue;
        };
        if sync_pages(va, frames, push) && push {
            mark_others(&mut copies.live, index, object);
        }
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
            mark_stale(copy.table);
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

/// A Worker whose program's memory is `space` gives the CPU away (it parks
/// in the kernel, or its program or thread ended): what the memory's copies
/// hold is the buffers' bytes from now on. Every thread of the program
/// shares the memory, so this is the copies of all of them.
pub fn sync_out(space: AddressSpace) {
    if !may_hold(space.raw()) || !may_sync(space) {
        return;
    }
    // A stale copy holds nothing its program wrote: it never took the
    // bytes it would overwrite.
    sync_all(true, |copy| copy.table == space.raw() && !copy.stale);
}

/// A Worker whose program's memory is `space` takes the CPU back, or its
/// program returns to its code from a call: the memory's copies of buffers
/// another mapper changed (or never filled) take the buffers' bytes now.
pub fn sync_in(space: AddressSpace) {
    if !is_stale(space.raw()) || !may_sync(space) {
        return;
    }
    clear_stale(space.raw());
    sync_all(false, |copy| {
        let fill = copy.table == space.raw() && copy.stale;
        if fill {
            copy.stale = false;
        }
        fill
    });
}

/// The copy at `index` is closing (`Copies::release`, under the registry's
/// lock): if its program runs on this Worker, what it holds is the
/// buffer's (`frames`) now.
pub(super) fn settle_closing(copies: &mut Copies, index: usize, frames: &[PhysAddr]) {
    let copy = &copies.live[index];
    let space = AddressSpace::from_raw(copy.table);
    if copy.stale || !crate::arch::aspace::runs_here(space) {
        return;
    }
    // A close is a call of the program's: the mask is closed.
    assert!(
        !crate::arch::irq::enabled(),
        "a buffer copy closed with the mask open"
    );
    if sync_pages(copy.va, frames, true) {
        let object = copy.object;
        mark_others(&mut copies.live, index, object);
    }
}

/// Whether a program whose memory is `space` must leave the CPU only inside
/// the kernel (`arch::wasm::preempt`): the memory holds a copy.
pub fn pins_to_gate(space: AddressSpace) -> bool {
    may_hold(space.raw())
}
