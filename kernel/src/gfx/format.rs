//! A framebuffer's geometry and pixel layout, in the kernel's own terms: the
//! machine's loader describes the firmware's screen with it
//! (`platform::handoff`), and a mode switch describes the new one.

/// Geometry of a linear framebuffer. Firmware data: [`super::sanitize`]
/// clamps it before anything sizes from it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameBufferInfo {
    /// Bytes the framebuffer spans.
    pub byte_len: usize,
    /// Pixels per row shown.
    pub width: usize,
    /// Rows.
    pub height: usize,
    pub pixel_format: PixelFormat,
    pub bytes_per_pixel: usize,
    /// Pixels from the start of one row to the start of the next (at least
    /// `width`; padding follows a row on some firmware).
    pub stride: usize,
}

/// How a pixel's bytes hold its colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelFormat {
    /// Red, green, blue in increasing byte order.
    Rgb,
    /// Blue, green, red in increasing byte order.
    Bgr,
    /// One grey byte.
    U8,
    /// Each channel at a bit position of the little-endian pixel.
    Unknown {
        red_position: u8,
        green_position: u8,
        blue_position: u8,
    },
}
