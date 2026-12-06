//! A client's slot lent to WebKit's thread: a whole frame is converted straight into the shared
//! memory the client will read, instead of into a queued buffer that the service copies on.
//!
//! The service lends one free frame slot per view ([`EventQueue::lend`]) and takes it back
//! ([`EventQueue::reclaim`]) before anything could unmap it (a resize, `DetachSlots`, an `AttachSlot`
//! over it, a lost or destroyed view). Every write into a lent slot happens **under the queue's lock**,
//! and `reclaim` takes that lock, so once it returns no write is under way and none can start: the
//! memory may go. A written slot waits as `ready` until [`EventQueue::drain`] hands it to the
//! service ([`SlotFrame`]), which gives it to the client in a `Frame` event; a newer whole frame
//! before that overwrites it (the latest wins, as for queued frames), and a delta before that is
//! applied to it in place.
//!
//! Nothing is ever read back from a slot into the service's state: the client can write its own slot,
//! and only hurts its own picture by it. A frame that does not fit (another size, no lent slot) takes
//! the queued path (`pictures`, `frames`).

use std::ptr::NonNull;

use super::pictures::Offset;
use super::pixels::Pixels;
use super::EventQueue;

/// A slot lent for one view.
#[derive(Debug)]
pub(super) struct Canvas {
    slot: usize,
    base: NonNull<u8>,
    len: usize,
    width: i32,
    height: i32,
    /// `Some` once a whole frame is written and waiting for the service, with the scroll offset its
    /// pixels were painted at (a view with deltas).
    ready: Option<Option<Offset>>,
}

// SAFETY: `base` is the address of process memory (a client's mapped slot) that the service keeps
// mapped until it has taken the canvas back under the queue's lock; every access to it is under that
// lock, so moving the canvas between threads with the queue is sound.
unsafe impl Send for Canvas {}

/// A whole frame written into a lent slot, for the service to send.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlotFrame {
    pub slot: usize,
    pub width: i32,
    pub height: i32,
    pub offset: Option<Offset>,
}

impl Canvas {
    /// Whether a `width` x `height` frame goes here.
    pub(super) fn fits(&self, width: i32, height: i32) -> bool {
        let bytes = (width as u64)
            .checked_mul(height as u64)
            .and_then(|pixels| pixels.checked_mul(4));
        width == self.width
            && height == self.height
            && bytes.is_some_and(|bytes| bytes <= self.len as u64)
    }

    pub(super) fn is_ready(&self) -> bool {
        self.ready.is_some()
    }

    /// The frame waiting here is stale (a frame of another size took the queued path).
    pub(super) fn discard(&mut self) {
        self.ready = None;
    }

    /// Write a whole frame. The caller checked [`Canvas::fits`] and `pixels.holds(width, height)`.
    pub(super) fn write_whole(&mut self, pixels: Pixels<'_>, offset: Option<Offset>) {
        self.write_rect(pixels, [0, 0, self.width, self.height]);
        self.ready = Some(offset);
    }

    /// Lay `rect` of `pixels` (a frame as large as this one) over the waiting frame, with the
    /// offset of the newer pixels if one was named. The caller checked `pixels.holds_rect`.
    pub(super) fn patch(&mut self, pixels: Pixels<'_>, rect: [i32; 4]) {
        self.write_rect(pixels, rect);
    }

    pub(super) fn set_offset(&mut self, offset: Option<Offset>) {
        if let (Some(ready), Some(offset)) = (&mut self.ready, offset) {
            *ready = Some(offset);
        }
    }

    fn write_rect(&mut self, pixels: Pixels<'_>, rect: [i32; 4]) {
        let [x, y, w, h] = rect.map(|v| v.max(0) as usize);
        let width = self.width as usize;
        for row in y..y + h {
            let at = (row * width + x) * 4;
            debug_assert!(at + w * 4 <= self.len);
            // SAFETY: the caller checked that `rect` lies inside this frame, and `fits` that the frame
            // lies inside the `len` mapped bytes at `base` (the lender's contract keeps them mapped
            // while the queue's lock is held). The source is the engine's own memory, never the slot.
            unsafe { pixels.write_row(width, x, row, w, self.base.as_ptr().add(at)) };
        }
    }

    /// Move the part of the waiting frame inside `shift`'s area by its offset, as a client does
    /// (`pictures::apply_shift`).
    pub(super) fn shift(&mut self, shift: [i32; 6]) {
        let [sx, sy, sw, sh, dx, dy] = shift;
        let (w, h) = (self.width, self.height);
        let (x0, y0) = (sx.max(0), sy.max(0));
        let (x1, y1) = (sx.saturating_add(sw).min(w), sy.saturating_add(sh).min(h));
        let (tx0, ty0) = (x0.saturating_add(dx).max(x0), y0.saturating_add(dy).max(y0));
        let (tx1, ty1) = (x1.saturating_add(dx).min(x1), y1.saturating_add(dy).min(y1));
        if tx1 <= tx0 || ty1 <= ty0 {
            return;
        }
        let stride = w as usize * 4;
        let row_bytes = (tx1 - tx0) as usize * 4;
        let rows = ty1 - ty0;
        for i in 0..rows {
            let row = if dy > 0 { rows - 1 - i } else { i };
            let to = (ty0 + row) as usize * stride + tx0 as usize * 4;
            let from = (ty0 + row - dy) as usize * stride + (tx0 - dx) as usize * 4;
            debug_assert!(to.max(from) + row_bytes <= self.len);
            // SAFETY: both rows lie inside the frame (the target is clamped to the area and the frame,
            // the source is the target moved back by the shift, inside the area), which lies inside
            // the mapped bytes. `copy` allows the overlap of a move.
            unsafe {
                let base = self.base.as_ptr();
                std::ptr::copy(base.add(from), base.add(to), row_bytes);
            }
        }
    }
}

impl EventQueue {
    /// Lend `view` the slot `slot`, whose memory is `len` bytes at `base`, for frames of `width` x
    /// `height`. A slot lent before for the view is replaced (the caller took it back first).
    ///
    /// # Safety
    /// The `len` bytes at `base` stay mapped and the caller writes none of them until it has taken
    /// the slot back ([`EventQueue::reclaim`]) or [`EventQueue::drain`] has handed it over.
    pub unsafe fn lend(
        &self,
        view: u64,
        slot: usize,
        base: NonNull<u8>,
        len: usize,
        width: i32,
        height: i32,
    ) {
        let canvas = Canvas {
            slot,
            base,
            len,
            width,
            height,
            ready: None,
        };
        self.lock().canvases.insert(view, canvas);
    }

    /// Take the slot lent to `view` back: `Some(ready)` when one was lent, `ready` when a whole frame
    /// was waiting in it. Once this returns, nothing writes into the slot. A waiting frame is dropped,
    /// and with it the base of the view's deltas (they would apply to a picture the client never
    /// gets): the engine paints whole next.
    pub fn reclaim(&self, view: u64) -> Option<bool> {
        let inner = &mut *self.lock();
        let canvas = inner.canvases.remove(&view)?;
        let ready = canvas.is_ready();
        if ready {
            if let Some(pictures) = inner.pictures.get_mut(&view) {
                pictures.lose_base(&mut inner.spares);
            }
        }
        Some(ready)
    }

    /// Take the slot lent to `view` back only if no whole frame waits in it, in one step under the
    /// lock: `true` when it was taken. A frame WebKit's thread wrote there since the last drain is newer
    /// than anything the service drained, so it must not be overwritten by an older copy.
    pub fn reclaim_unused(&self, view: u64) -> bool {
        let inner = &mut *self.lock();
        match inner.canvases.get(&view) {
            Some(canvas) if !canvas.is_ready() => inner.canvases.remove(&view).is_some(),
            _ => false,
        }
    }

    /// The slot lent to `view`, if any (tests and the service's own checks).
    pub fn lent(&self, view: u64) -> Option<usize> {
        self.lock().canvases.get(&view).map(|canvas| canvas.slot)
    }
}

impl super::Inner {
    /// The whole frames written into lent slots, taken: those slots are the service's again.
    pub(super) fn take_slot_frames(&mut self) -> Vec<(u64, SlotFrame)> {
        let ready: Vec<u64> = self
            .canvases
            .iter()
            .filter(|(_, canvas)| canvas.is_ready())
            .map(|(view, _)| *view)
            .collect();
        ready
            .into_iter()
            .filter_map(|view| {
                let canvas = self.canvases.remove(&view)?;
                let frame = SlotFrame {
                    slot: canvas.slot,
                    width: canvas.width,
                    height: canvas.height,
                    offset: canvas.ready.flatten(),
                };
                Some((view, frame))
            })
            .collect()
    }
}
