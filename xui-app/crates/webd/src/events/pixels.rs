//! Pixels as the engine hands them over: opaque RGBA rows (the tests, the old ABI's shape) or Skia's
//! premultiplied BGRA as WebKit painted it (`webd_ui_frame`, `webd_ui_frame_delta`), with its stride.
//!
//! The conversion to the client's opaque RGBA happens where the pixels land (a lent slot, a queued
//! buffer, a delta's rectangle), so a whole frame is read once and written once on its way to the
//! client instead of being converted into one buffer and copied through two more
//! (docs/perf/sweep-2026-12-06/web.md, finding 2).

/// A picture's rows, top row first.
#[derive(Clone, Copy, Debug)]
pub enum Pixels<'a> {
    /// Opaque RGBA, `width * 4` bytes per row, copied as they are.
    Rgba(&'a [u8]),
    /// BGRA as Skia paints it (N32 on this target), `stride` bytes per row; written as opaque RGBA.
    Bgra { bytes: &'a [u8], stride: usize },
}

impl Pixels<'_> {
    /// Bytes per row for a picture `width` pixels wide.
    fn stride(&self, width: usize) -> usize {
        match self {
            Pixels::Rgba(_) => width * 4,
            Pixels::Bgra { stride, .. } => *stride,
        }
    }

    fn bytes(&self) -> &[u8] {
        match self {
            Pixels::Rgba(bytes) | Pixels::Bgra { bytes, .. } => bytes,
        }
    }

    /// Whether the pixels hold a whole `width` x `height` picture (positive sides, every row in reach).
    pub fn holds(&self, width: i32, height: i32) -> bool {
        let (Ok(w), Ok(h)) = (usize::try_from(width), usize::try_from(height)) else {
            return false;
        };
        let Some(row) = w.checked_mul(4) else {
            return false;
        };
        let stride = self.stride(w);
        let needed = h
            .checked_sub(1)
            .and_then(|rows| rows.checked_mul(stride))
            .and_then(|start| start.checked_add(row));
        w > 0 && stride >= row && needed.is_some_and(|needed| needed <= self.bytes().len())
    }

    /// Whether `rect` (`[x, y, width, height]`) lies inside a `width` x `height` picture these
    /// pixels hold.
    pub fn holds_rect(&self, width: i32, height: i32, rect: [i32; 4]) -> bool {
        let [x, y, w, h] = rect.map(i64::from);
        let (width, height) = (i64::from(width), i64::from(height));
        let inside = x >= 0 && y >= 0 && w >= 0 && h >= 0 && x + w <= width && y + h <= height;
        inside && self.holds(width as i32, height as i32)
    }

    /// The bytes of row `y`, pixels `x .. x + count`. The caller checked the rectangle
    /// ([`Pixels::holds_rect`]).
    fn row(&self, width: usize, x: usize, y: usize, count: usize) -> &[u8] {
        let start = y * self.stride(width) + x * 4;
        &self.bytes()[start..start + count * 4]
    }

    /// Append row `y`, pixels `x .. x + count`, to `out` as opaque RGBA.
    pub fn extend_row(&self, width: usize, x: usize, y: usize, count: usize, out: &mut Vec<u8>) {
        let row = self.row(width, x, y, count);
        let at = out.len();
        out.resize(at + row.len(), 0);
        self.convert(row, &mut out[at..]);
    }

    /// Write row `y`, pixels `x .. x + count`, as opaque RGBA to `out`.
    ///
    /// # Safety
    /// `out` is valid for writes of `count * 4` bytes and does not overlap the source.
    pub unsafe fn write_row(&self, width: usize, x: usize, y: usize, count: usize, out: *mut u8) {
        let row = self.row(width, x, y, count);
        match self {
            // SAFETY: the caller's contract; `row` is `count * 4` bytes.
            Pixels::Rgba(_) => unsafe {
                std::ptr::copy_nonoverlapping(row.as_ptr(), out, row.len())
            },
            // SAFETY: the same.
            Pixels::Bgra { .. } => unsafe { bgra_to_rgba(row, out) },
        }
    }

    fn convert(&self, row: &[u8], out: &mut [u8]) {
        match self {
            Pixels::Rgba(_) => out.copy_from_slice(row),
            // SAFETY: `out` is a slice of exactly `row.len()` bytes, apart from `row`.
            Pixels::Bgra { .. } => unsafe { bgra_to_rgba(row, out.as_mut_ptr()) },
        }
    }
}

/// Skia's BGRA to opaque RGBA, one 32-bit load and store per pixel. Built for speed whatever the
/// crate's profile: it runs over every byte of a frame on WebKit's main thread.
///
/// # Safety
/// `out` is valid for writes of `row.len()` bytes and does not overlap `row`. Raw writes, never a
/// `&mut [u8]`: `out` may be a client's shared slot, which that client can touch at any time.
#[optimize(speed)]
pub unsafe fn bgra_to_rgba(row: &[u8], out: *mut u8) {
    let (pixels, _) = row.as_chunks::<4>();
    for (i, pixel) in pixels.iter().enumerate() {
        let v = u32::from_le_bytes(*pixel);
        let swapped = 0xff00_0000 | ((v & 0xff) << 16) | (v & 0xff00) | ((v >> 16) & 0xff);
        // SAFETY: the caller's contract: `i * 4 + 4 <= row.len()` bytes are writable at `out`.
        unsafe { std::ptr::write_unaligned(out.add(i * 4).cast::<u32>(), swapped.to_le()) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bgra_becomes_opaque_rgba_and_rgba_is_copied() {
        // Two rows of two pixels with a stride of three pixels (padding = 0xee).
        let mut bgra = Vec::new();
        for y in 0..2u8 {
            for x in 0..3u8 {
                bgra.extend_from_slice(&[10 * y + x, 100, 200, if x == 2 { 0xee } else { 7 }]);
            }
        }
        let pixels = Pixels::Bgra {
            bytes: &bgra,
            stride: 12,
        };
        assert!(
            pixels.holds(2, 2) && pixels.holds(3, 2) && !pixels.holds(4, 2) && !pixels.holds(2, 3)
        );
        let mut out = Vec::new();
        pixels.extend_row(2, 1, 1, 1, &mut out);
        assert_eq!(out, [200, 100, 11, 0xff]);
        let rgba = [1u8, 2, 3, 4];
        let mut out = Vec::new();
        Pixels::Rgba(&rgba).extend_row(1, 0, 0, 1, &mut out);
        assert_eq!(out, rgba);
    }

    #[test]
    fn a_rectangle_must_lie_inside_and_sides_must_be_sane() {
        let rgba = [0u8; 16];
        let pixels = Pixels::Rgba(&rgba);
        assert!(pixels.holds_rect(2, 2, [1, 1, 1, 1]));
        assert!(!pixels.holds_rect(2, 2, [1, 1, 2, 1]));
        assert!(!pixels.holds_rect(2, 2, [-1, 0, 1, 1]));
        assert!(!pixels.holds_rect(2, 3, [0, 0, 1, 1]), "too few bytes");
        assert!(!pixels.holds(0, 2) && !pixels.holds(2, 0) && !pixels.holds(-1, 2));
        assert!(
            !Pixels::Bgra {
                bytes: &rgba,
                stride: 4
            }
            .holds(2, 1),
            "a stride under a row"
        );
        assert!(!Pixels::Rgba(&rgba).holds(i32::MAX, 2));
    }
}
