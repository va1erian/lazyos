//! Buffer slots and the pipelined present (issue #361): the compositor side
//! of `AttachBufferSlot`, `AttachBuffer` (slot 0, legacy) and the one-way
//! `Present`, with the `BufferRelease`/`FrameDone` events it answers with.
//!
//! The rules live in `surfbuf::SlotTable` (host- and kernel-tested); this
//! module maps them onto Messenger parcels, shared-buffer mappings and
//! repaints. `Surface::pixels`/`bytes` always mirror the *current* slot, so
//! the renderer never has to know slots exist.

use libmessenger::Buffer;
use surfbuf::{clip_damage, Area};
use user::messenger::display::{self, wire, Rect};
use user::messenger::{self, Endpoint};
use user::sys;

use super::compositor::Compositor;
use super::surface::Surface;

/// One shared buffer the compositor has mapped for a slot.
#[derive(Clone, Copy, Debug)]
pub(super) struct Mapping {
    /// Address in the compositor's address space.
    pub(super) va: u64,
    /// Bytes the compositor may read (the surface's `width * height * 4`).
    pub(super) bytes: u64,
    /// The compositor's handle for the buffer, closed to unmap it.
    pub(super) handle: u64,
    /// The content width the buffer was attached for, in pixels. The window
    /// may since have been resized, so the renderer must use this, not the
    /// surface's current content size, as the source stride.
    pub(super) width: i32,
    /// The content height the buffer was attached for, in pixels.
    pub(super) height: i32,
}

impl Mapping {
    /// Unmap and drop the compositor's reference; the client keeps its own.
    fn unmap(self) {
        let _ = sys::buffer_close(self.handle);
    }
}

impl Surface {
    /// Point `pixels`/`bytes` and the buffer dimensions at the current slot
    /// (or clear them).
    pub(super) fn sync_pixels(&mut self) {
        let (va, bytes, width, height) = self.slots.current().map_or((0, 0, 0, 0), |mapping| {
            (mapping.va, mapping.bytes, mapping.width, mapping.height)
        });
        self.pixels = va;
        self.bytes = bytes;
        self.buf_w = width;
        self.buf_h = height;
    }

    /// Unmap every slot; the surface is going away.
    pub(super) fn release_buffers(&mut self) {
        for mapping in self.slots.take_all().into_iter().flatten() {
            mapping.unmap();
        }
        self.sync_pixels();
    }
}

/// Serve `AttachBuffer` (`slot == None`, the legacy slot-0 replace) or
/// `AttachBufferSlot` with the decoded `pixels` the request carried. On any
/// refusal the buffer is closed, so a bad request cannot leak the
/// compositor's handles.
pub(super) fn attach(
    sender: u64,
    surfaces: &mut [Surface],
    id: u64,
    slot: Option<u32>,
    pixels: &Buffer,
) -> Result<(), i64> {
    let result = try_attach(sender, surfaces, id, slot, pixels);
    if result.is_err() {
        let _ = sys::buffer_close(pixels.handle);
    }
    result
}

/// [`attach`] without the cleanup; errors are positive errno values.
fn try_attach(
    sender: u64,
    surfaces: &mut [Surface],
    id: u64,
    slot: Option<u32>,
    pixels: &Buffer,
) -> Result<(), i64> {
    // An unknown id is `ENOENT`, not `EINVAL` (issue #498): the window was
    // closed before this attach arrived, which a client tells apart from a
    // refused size (`EINVAL`) that it can retry after the next `Configure`.
    let Some(surface) = surfaces.iter_mut().find(|surface| surface.id == id) else {
        return Err(messenger::errno::ENOENT);
    };
    if surface.owner != sender {
        // Only the surface's own client may attach its pixels (issue #176:
        // any caller that guessed the id could spoof another app's window).
        return Err(messenger::errno::EACCES);
    }
    // The field's length is the sender's claim about how many bytes the
    // surface needs; never trust it to cover the geometry the compositor
    // paints. The mapping records the size it was attached for, so the
    // renderer's stride is always the attach-time width even after a resize;
    // a too-small buffer (an old-size attach racing a grow) is refused and
    // the client attaches again after its pending `Configure`. Checked `u64`
    // arithmetic avoids the wrap a pathological width/height could otherwise
    // cause in the `i32` product (issue #176); `CreateSurface` also bounds
    // both to the screen size.
    let expected = (surface.w.max(0) as u64)
        .checked_mul(surface.h.max(0) as u64)
        .and_then(|area| area.checked_mul(4))
        .ok_or(messenger::errno::EINVAL)?;
    if pixels.len < expected {
        return Err(messenger::errno::EINVAL);
    }
    // The mapped size is the truth about the range the field claims.
    let (va, size) = sys::buffer_map(pixels.handle).map_err(|code| -code)?;
    if !pixels.fits(size) {
        return Err(messenger::errno::EINVAL);
    }
    let mapping = Mapping {
        va: va + pixels.offset,
        bytes: expected,
        handle: pixels.handle,
        width: surface.w,
        height: surface.h,
    };
    let attached = match slot {
        Some(slot) => surface.slots.attach(slot, mapping),
        None => surface.slots.attach_legacy(mapping),
    };
    let replaced = attached.map_err(|error| match error {
        surfbuf::AttachError::BadSlot => messenger::errno::EINVAL,
        surfbuf::AttachError::Busy => messenger::errno::EBUSY,
    })?;
    if let Some(old) = replaced {
        old.unmap();
    }
    surface.sync_pixels();
    Ok(())
}

impl Compositor {
    /// Serve a one-way `Present`: swap in the slot, composite the damage,
    /// then answer with `BufferRelease` (if the current slot changed) and
    /// `FrameDone`.
    ///
    /// There is no reply path, so a request the sender does not own or that
    /// does not decode is dropped silently. A refused slot (unattached or out
    /// of range) changes nothing but is handed straight back with a
    /// `BufferRelease` (the compositor never read it) before its `FrameDone`,
    /// so a client pacing on either cannot stall.
    pub(super) fn present(&mut self, sender: u64, args: wire::PresentArgs) {
        let Some(surface) = self
            .surfaces
            .iter_mut()
            .find(|surface| surface.id == args.surface)
        else {
            return;
        };
        if surface.owner != sender {
            return;
        }
        let events = Endpoint::from_raw(surface.events);
        let outcome = surface.slots.present(args.slot);
        if outcome.is_ok() {
            surface.sync_pixels();
        }
        // A minimized surface is not painted; the swap above is all it needs.
        // Damage is content-relative but only the current buffer's pixels were
        // drawn, so clip to the buffer and the content.
        let clip_w = surface.buf_w.min(surface.w).max(0) as u32;
        let clip_h = surface.buf_h.min(surface.h).max(0) as u32;
        let (rects, count) = if outcome.is_ok() && !surface.minimized {
            clip_damage(
                clip_w,
                clip_h,
                args.damage.iter().map(|rect| Area {
                    x: rect.x,
                    y: rect.y,
                    w: rect.w,
                    h: rect.h,
                }),
            )
        } else {
            ([Area::default(); surfbuf::MAX_DAMAGE], 0)
        };
        // Damage is relative to the content origin (a chromeless surface's
        // content is all of it).
        let content = surface.content();
        let origin = (content.x, content.y);
        let mut damage = [Rect::default(); surfbuf::MAX_DAMAGE];
        for (slot, area) in damage.iter_mut().zip(&rects[..count]) {
            // Clipped to the surface, which is bounded by the screen, so
            // these fit `i32`.
            *slot = Rect::new(
                origin.0 + area.x as i32,
                origin.1 + area.y as i32,
                area.w as i32,
                area.h as i32,
            );
        }
        // One pass: the cursor is lifted and stamped once, not per rectangle.
        self.repaint_rects(&damage[..count.min(damage.len())]);
        // The slot to hand back: the one this present replaced, or, for a
        // refused present, the slot the client just submitted.
        let released = match outcome {
            Ok(replaced) => replaced,
            Err(_) => Some(args.slot),
        };
        if let Some(slot) = released {
            let _ = display::send_event(
                &events,
                &mut self.scratch,
                wire::METHOD_BUFFERRELEASE,
                wire::encode_buffer_release_args(&wire::BufferReleaseArgs {
                    surface: args.surface,
                    slot,
                }),
            );
        }
        let _ = display::send_event(
            &events,
            &mut self.scratch,
            wire::METHOD_FRAMEDONE,
            wire::encode_frame_done_args(&wire::FrameDoneArgs {
                surface: args.surface,
                seq: args.seq,
            }),
        );
    }
}
