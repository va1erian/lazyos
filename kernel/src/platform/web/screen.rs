//! The screen on the page (stage WA3, docs/arch-abstraction-plan.md 5.2):
//! the framebuffer is a range of the kernel's memory, which the page shows
//! on a canvas. Nothing here copies a pixel; it only says which rows
//! changed, so the page copies those and no others.
//!
//! Every write the kernel makes to the framebuffer goes through
//! `gfx::Framebuffer`, which reports the byte span it wrote
//! (`platform::framebuffer_written`). Each row in that span gets its bit in
//! [`DIRTY`], and the first damage after the page last looked sets
//! [`PENDING`] and wakes the page, which waits on that word
//! (`Atomics.waitAsync`), takes the rows on its next animation frame and
//! clears the word again (`tools/wasm/web/screen.mjs`). So the page draws at
//! most once a frame, and only when something changed: nothing polls.
//!
//! The page reads and clears the words with atomics only; a row written
//! while the page copies it is marked again and copied on the next frame,
//! so no damage is lost. Rows, not rectangles: a row is 4 KiB at the
//! console's width, and the page's cost is in the copy into a canvas, which
//! a row's width does not change much (5.6, "Canvas").

use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use super::handoff::{SCREEN_BASE, SCREEN_HEIGHT, SCREEN_WIDTH};

/// Bytes per pixel of the page's framebuffer.
const PIXEL_BYTES: usize = 4;
/// Bytes per row.
const ROW_BYTES: usize = SCREEN_WIDTH * PIXEL_BYTES;
/// Words of the damage map: one bit per row.
const WORDS: usize = SCREEN_HEIGHT.div_ceil(32);

/// Bit `y % 32` of word `y / 32` is set while row `y` waits for the page.
static DIRTY: [AtomicU32; WORDS] = [const { AtomicU32::new(0) }; WORDS];
/// 1 once damage waits for the page; the page waits on it and sets it back
/// to 0 before it takes the rows.
static PENDING: AtomicU32 = AtomicU32::new(0);
/// Times the page was woken, for the suite.
static WAKES: AtomicUsize = AtomicUsize::new(0);

/// Tell the host where the screen and its damage map are.
pub fn announce() {
    super::host::screen(
        SCREEN_BASE,
        SCREEN_WIDTH,
        SCREEN_HEIGHT,
        &DIRTY[0],
        WORDS,
        &PENDING,
    );
}

/// The framebuffer bytes `[start, end)` were written: mark their rows.
/// A span outside the framebuffer (a test's own buffer) is ignored.
pub fn written(start: usize, end: usize) {
    let Some((first, last)) = rows(start, end) else {
        return;
    };
    // Always the read-modify-write, even for a bit already set: its
    // release orders the pixels just written before it, so a page that
    // takes the bit (an acquire) copies them; a plain load of a set bit
    // would let the page take the bit and copy the row before they land.
    // Sequentially consistent, as the page's atomics are: its store of 0
    // to the pending word and its swap of the map against this mark and
    // this load, so either the page takes the mark or this sees the 0 and
    // wakes it.
    // One read-modify-write a word of 32 rows, not one a row.
    for word in first / 32..=last / 32 {
        let low = (word * 32).max(first) % 32;
        let high = (word * 32 + 31).min(last) % 32;
        let mask = (u32::MAX >> (31 - high)) & (u32::MAX << low);
        DIRTY[word].fetch_or(mask, Ordering::SeqCst);
    }
    if PENDING.load(Ordering::SeqCst) == 0 && PENDING.swap(1, Ordering::SeqCst) == 0 {
        WAKES.fetch_add(1, Ordering::Relaxed);
        super::host::notify(&PENDING);
    }
}

/// The rows `[first, last]` the bytes `[start, end)` touch, clamped to the
/// screen; `None` when they miss it or are empty.
pub fn rows(start: usize, end: usize) -> Option<(usize, usize)> {
    let screen_end = SCREEN_BASE + ROW_BYTES * SCREEN_HEIGHT;
    let start = start.max(SCREEN_BASE);
    let end = end.min(screen_end);
    if start >= end {
        return None;
    }
    Some((
        (start - SCREEN_BASE) / ROW_BYTES,
        (end - 1 - SCREEN_BASE) / ROW_BYTES,
    ))
}

/// Take the damage as the page does: the rows marked, every mark cleared.
#[cfg(lazyos_tests)]
pub fn take_for_test() -> alloc::vec::Vec<usize> {
    PENDING.store(0, Ordering::Release);
    let mut taken = alloc::vec::Vec::new();
    for (index, word) in DIRTY.iter().enumerate() {
        let bits = word.swap(0, Ordering::AcqRel);
        for bit in 0..32 {
            if bits & (1 << bit) != 0 {
                taken.push(index * 32 + bit);
            }
        }
    }
    taken
}

/// Whether damage waits for the page, and how often it was woken.
#[cfg(lazyos_tests)]
pub fn pending_for_test() -> (bool, usize) {
    (
        PENDING.load(Ordering::Acquire) != 0,
        WAKES.load(Ordering::Relaxed),
    )
}

/// The screen's base, width and height, for the suite.
#[cfg(lazyos_tests)]
pub fn geometry_for_test() -> (usize, usize, usize) {
    (SCREEN_BASE, SCREEN_WIDTH, SCREEN_HEIGHT)
}
