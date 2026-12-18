//! Keeping copies exact at their Worker's handoffs (see `copies`): a push
//! makes what a copy holds the buffer's bytes and marks every other copy of
//! a buffer that changed stale; a pull fills a stale copy from the frames.
//! A copy is synced [`CHUNK_PAGES`] at a time, each one host call
//! (`host::user_sync`), which compares and copies page by page between the
//! program's memory and the kernel's frames.
//!
//! A chunk runs under the registry's lock with the mask closed (the host
//! call has no poll point), so no frame list is cloned and nothing
//! allocates; between chunks the lock is let go and a poll point passed,
//! so no stretch with interrupts off grows with the buffer. Letting go is
//! sound: with the mask closed only this Worker runs kernel code, the poll
//! point's interrupt handlers take no lock but the i8042's, and the
//! deadline timer asks [`pins_to_gate`], which takes none, so the copies
//! and buffers are as they were when the lock is taken again. The one
//! exception is a copy closed on its own Worker ([`settle_closing`]), which
//! the registry's lock is held around: it is pushed whole.

use super::*;
use crate::platform::host;

/// Pages synced in one host call, under the lock: 256 KiB.
const CHUNK_PAGES: usize = 64;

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

/// Sync the live copy at `index` of `space`, chunk by chunk (see the
/// module's notes), if `wanted` says it is to be synced (under the lock):
/// whether a pushed page differed.
fn sync_copy(index: usize, push: bool, wanted: impl Fn(&mut Replica) -> bool) -> bool {
    let mut changed = false;
    let mut start = 0;
    loop {
        let more = {
            let mut guard = REGISTRY.lock();
            let Registry {
                buffers, copies, ..
            } = &mut *guard;
            let Some(copy) = copies.live.get_mut(index) else {
                return changed;
            };
            if start == 0 && !wanted(copy) {
                return false;
            }
            let Some(frames) = frames_of(buffers, copy.object) else {
                return changed;
            };
            let end = (start + CHUNK_PAGES).min(frames.len());
            let va = copy.va + start as u64 * PAGE_SIZE;
            changed |= sync_pages(va, &frames[start..end], push);
            start = end;
            end < frames.len()
        };
        if !more {
            return changed;
        }
        crate::latency::window::poll_point();
    }
}

/// How many copies are live now.
fn live_count() -> usize {
    REGISTRY.lock().copies.live.len()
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
    for index in 0..live_count() {
        // A stale copy holds nothing its program wrote: it never took the
        // bytes it would overwrite.
        let mine = |copy: &mut Replica| copy.table == space.raw() && !copy.stale;
        if sync_copy(index, true, mine) {
            let mut guard = REGISTRY.lock();
            let live = &mut guard.copies.live;
            let object = live[index].object;
            mark_others(live, index, object);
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
    flag.store(false, Ordering::Relaxed);
    for index in 0..live_count() {
        let stale = |copy: &mut Replica| {
            let fill = copy.table == space.raw() && copy.stale;
            if fill {
                copy.stale = false;
            }
            fill
        };
        sync_copy(index, false, stale);
    }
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

/// Whether the program of task `slot` must leave the CPU only inside the
/// kernel (`arch::wasm::preempt`): it holds a copy.
pub fn pins_to_gate(slot: usize) -> bool {
    HELD.get(slot)
        .is_some_and(|word| word.load(Ordering::Relaxed) != 0)
}
