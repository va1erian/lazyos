//! Slots lent to WebKit's thread (`events::canvas`): one free frame slot per visible view, so the
//! next whole frame is converted straight into the memory the client reads.
//!
//! The one rule that keeps this sound: **a lent slot is taken back from the queue before its memory
//! can go** ([`Service::take_back_canvas`]: before `Resize`, `DetachSlots`, an `AttachSlot` over it,
//! and a lost or destroyed view). A hidden view keeps its lent slot (it paints nothing, and a frame
//! painted just before it was hidden is still delivered), but is not lent a new one. The queue writes only under its lock and `reclaim` takes that lock,
//! so after it no write is under way. A client cannot release or attach over a lent slot
//! (`Slots::release`, `Slots::attach`), and the service's own copies never pick one (`acquire` skips
//! it), so nothing else writes it while it is lent.

use super::{Note, Service};
use crate::config::frame_bytes;
use crate::engine::Engine;
use crate::events::SlotFrame;
use crate::fabric::Fabric;

impl<E: Engine, F: Fabric> Service<E, F> {
    /// Lend a slot to every view that can take a frame now.
    pub(super) fn offer_canvases(&mut self) {
        for id in self.views.ids() {
            self.offer_canvas(id);
        }
    }

    /// Lend `id` its lowest free frame slot, unless it has one lent, is hidden, lost or backing off.
    pub(super) fn offer_canvas(&mut self, id: u64) {
        let now = self.now_ms;
        let Some(view) = self.views.any_mut(id) else {
            return;
        };
        if view.lost.is_some()
            || !view.visible
            || view.backing_off(now)
            || view.slots.lent().is_some()
        {
            return;
        }
        let (Ok(width), Ok(height)) = (i32::try_from(view.width), i32::try_from(view.height))
        else {
            return;
        };
        let Ok(needed) = usize::try_from(frame_bytes(view.width, view.height)) else {
            return;
        };
        let Some(slot) = view.slots.lend() else {
            return;
        };
        let base = view
            .slots
            .memory_mut(slot)
            .filter(|memory| memory.capacity() >= needed)
            .and_then(|memory| memory.lend());
        let Some(base) = base else {
            view.slots.unlend(slot);
            return;
        };
        // SAFETY: the mapping stays in the view's slot table, mapped, until `take_back_canvas` (which
        // every path that detaches or drops slots calls first) has reclaimed it; while it is lent the
        // service never writes it (`acquire` skips a lent slot) and the client cannot replace it.
        // `needed` bytes fit in the mapping (checked against its capacity just above).
        unsafe { self.queue.lend(id, slot, base, needed, width, height) };
    }

    /// Take the slot lent to `id` back from WebKit's thread: free again, nothing writes it any more.
    /// A frame that was waiting in it is owed to the client; an unused slot owes nothing (asking for
    /// a whole frame then would repaint the page for every delta that needs the slot).
    pub(super) fn take_back_canvas(&mut self, id: u64) {
        let was_ready = self.queue.reclaim(id) == Some(true);
        if let Some(view) = self.views.any_mut(id) {
            if let Some(slot) = view.slots.lent() {
                view.slots.unlend(slot);
                if was_ready {
                    view.want_frame();
                }
            }
        }
    }

    /// A free frame slot for a copy the service makes itself (a queued frame or a delta), busy now.
    /// When only the lent slot is free it is taken back for this (a delta must not wait for a whole
    /// frame that may never come), unless WebKit's thread has written a whole frame into it since the
    /// drain: that frame is newer than the copy, which is dropped instead (the frame goes out at the
    /// next drain).
    pub(super) fn free_slot(&mut self, id: u64) -> Option<usize> {
        let view = self.views.any_mut(id)?;
        if let Some(slot) = view.slots.acquire() {
            return Some(slot);
        }
        let lent = view.slots.lent()?;
        if !self.queue.reclaim_unused(id) {
            return None;
        }
        let view = self.views.any_mut(id)?;
        view.slots.unlend(lent);
        view.slots.acquire()
    }

    /// A whole frame written into the slot lent to `id`: the client's now, if it still fits. `true`
    /// when the client was told.
    pub(super) fn deliver_slot_frame(&mut self, id: u64, frame: SlotFrame) -> bool {
        let now = self.now_ms;
        let Some(view) = self.views.any_mut(id) else {
            return false;
        };
        if view.slots.lent() != Some(frame.slot) {
            // Taken back since (the queue had already handed it over): nothing to send.
            return false;
        }
        let size_ok = u32::try_from(frame.width).is_ok_and(|w| w == view.width)
            && u32::try_from(frame.height).is_ok_and(|h| h == view.height);
        if view.lost.is_some() || view.backing_off(now) || !size_ok {
            view.slots.unlend(frame.slot);
            view.want_frame();
            self.note(Note::FrameDropped {
                view: id,
                why: "lent slot no longer fits",
            });
            return false;
        }
        view.slots.hand_out(frame.slot);
        let size = (view.width, view.height);
        self.meter.lent();
        self.announce_frame(id, frame.slot, size, frame.offset)
    }
}
