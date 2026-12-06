//! Whole frames and deltas from WebKit's thread (`webd_ui_frame`, `webd_ui_frame_delta`): written into
//! the view's lent slot when it has one of the frame's size (`canvas`), else converted into a queued
//! buffer (`pictures` for a view with deltas, `frames` otherwise). Either way the engine's BGRA is read
//! once, under the queue's lock.

use super::pictures::Offset;
use super::pixels::Pixels;
use super::{EventQueue, FrameNow, Inner};

impl EventQueue {
    /// A whole frame.
    pub(super) fn whole_frame(&self, view: u64, pixels: Pixels<'_>, width: i32, height: i32) {
        if !pixels.holds(width, height) {
            return;
        }
        let now = self.now_ms();
        {
            let inner = &mut *self.lock();
            inner.spares.at(now);
            if !inner.frame_into_canvas(view, pixels, width, height) {
                inner.frame_into_queue(view, pixels, width, height);
            }
        }
        self.ring();
    }

    /// A delta of a view with deltas: `true` when it is refused (the engine paints a whole frame next).
    pub fn frame_delta(
        &self,
        view: u64,
        pixels: Pixels<'_>,
        width: i32,
        height: i32,
        shift: Option<[i32; 6]>,
        rects: &[[i32; 4]],
    ) -> bool {
        let now = self.now_ms();
        let refused = {
            let inner = &mut *self.lock();
            inner.spares.at(now);
            inner.delta(view, pixels, width, height, shift, rects)
        };
        if !refused {
            self.ring();
        }
        refused
    }
}

impl Inner {
    /// Write the frame into the view's lent slot; `false` when there is none of its size.
    fn frame_into_canvas(
        &mut self,
        view: u64,
        pixels: Pixels<'_>,
        width: i32,
        height: i32,
    ) -> bool {
        let Some(canvas) = self.canvases.get_mut(&view) else {
            return false;
        };
        if !canvas.fits(width, height) {
            // Painted at another size than the slot's: what waits there is older still.
            canvas.discard();
            return false;
        }
        // What waited in the queue is superseded: its buffer is the next copy's.
        let offset = match self.pictures.get_mut(&view) {
            Some(pictures) => pictures.supersede(&mut self.spares, width, height),
            None => {
                if let Some(old) = self.frames.remove(&view) {
                    self.spares.keep(old.rgba);
                }
                None
            }
        };
        canvas.write_whole(pixels, offset);
        true
    }

    fn frame_into_queue(&mut self, view: u64, pixels: Pixels<'_>, width: i32, height: i32) {
        // A view with deltas keeps its whole frames in order with its deltas.
        if let Some(pictures) = self.pictures.get_mut(&view) {
            pictures.post_whole(&mut self.spares, pixels, width, height);
            return;
        }
        // A frame still waiting is overwritten; otherwise a buffer the service gave back.
        let bytes = width as usize * height as usize * 4;
        let spares = &mut self.spares;
        let slot = self.frames.entry(view).or_insert_with(|| FrameNow {
            width: 0,
            height: 0,
            rgba: spares.take(bytes),
        });
        slot.width = width;
        slot.height = height;
        slot.rgba.clear();
        slot.rgba.reserve(bytes);
        for row in 0..height as usize {
            pixels.extend_row(width as usize, 0, row, width as usize, &mut slot.rgba);
        }
    }

    fn delta(
        &mut self,
        view: u64,
        pixels: Pixels<'_>,
        width: i32,
        height: i32,
        shift: Option<[i32; 6]>,
        rects: &[[i32; 4]],
    ) -> bool {
        // Not a view with deltas (or gone): nothing to apply it to.
        let Some(pictures) = self.pictures.get_mut(&view) else {
            return true;
        };
        let waiting = self
            .canvases
            .get_mut(&view)
            .filter(|canvas| canvas.is_ready() && canvas.fits(width, height));
        match waiting {
            Some(canvas) => {
                // A whole frame still waits in the slot: the delta is applied to it there, and it is
                // still one whole picture.
                let offset: Option<Offset> = pictures.take_staged();
                if pictures.base() != Some((width, height))
                    || !rects
                        .iter()
                        .all(|rect| pixels.holds_rect(width, height, *rect))
                {
                    pictures.drop_base();
                    return true;
                }
                if let Some(shift) = shift {
                    canvas.shift(shift);
                }
                for rect in rects {
                    canvas.patch(pixels, *rect);
                }
                canvas.set_offset(offset);
                false
            }
            None => pictures.post_delta(&mut self.spares, pixels, width, height, shift, rects),
        }
    }
}
