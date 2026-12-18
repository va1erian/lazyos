//! Per-task floating-point state (S7) on WebAssembly. A program's floats
//! live in its own locals and stack, which no switch touches, so a task has
//! no register image to save: what the neutral kernel keeps per task here is
//! the image a signal frame carries and `rt_sigreturn` hands back, a small
//! block of words held for the slot.

use crate::sync::lock::Lock;
use alloc::collections::BTreeMap;

/// The smallest image a signal frame may hand back.
pub const MIN_IMAGE: usize = WORDS * 8;
/// The alignment an image in user memory needs.
pub const IMAGE_ALIGN: usize = 16;

/// Words in an image.
const WORDS: usize = 8;

/// One task's image.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct FpState {
    words: [u64; WORDS],
}

impl FpState {
    /// The power-on image.
    pub const ZERO: FpState = FpState { words: [0; WORDS] };

    /// Replace word `index` of the image (the contract suite's marker).
    #[cfg(lazyos_tests)]
    pub fn set_word(&mut self, index: usize, value: u64) {
        if let Some(word) = self.words.get_mut(index) {
            *word = value;
        }
    }

    /// Whether the two images restore the same state.
    #[cfg(lazyos_tests)]
    pub fn same_state(&self, other: &FpState) -> bool {
        self == other
    }
}

/// The images of the slots that have one other than [`FpState::ZERO`].
static IMAGES: Lock<BTreeMap<usize, FpState>> = Lock::new("wasm fp images", BTreeMap::new());

/// Bytes of the image a signal frame carries.
#[cfg(lazyos_tests)]
pub fn state_size() -> usize {
    MIN_IMAGE
}

/// Nothing is live in a register: a switch saves nothing.
pub(crate) fn save(_slot: usize) {}

/// Nothing is live in a register: a switch loads nothing.
pub(crate) fn restore(_slot: usize) {}

/// Give `slot` the power-on state (a new task).
pub(crate) fn reset(slot: usize) {
    IMAGES.lock().remove(&slot);
}

/// A new task starts from the power-on state: its creator's floats are in
/// the creator's own memory.
pub(crate) fn inherit_live(slot: usize) {
    reset(slot);
}

/// Reset the running task's state (`exec`).
pub(crate) fn reset_live(slot: usize) {
    reset(slot);
}

/// The image of `slot` now (a signal frame).
pub fn capture(slot: usize) -> FpState {
    IMAGES.lock().get(&slot).copied().unwrap_or(FpState::ZERO)
}

/// Make `image` the image of `slot` (`rt_sigreturn`).
pub fn load(slot: usize, image: &FpState) {
    IMAGES.lock().insert(slot, *image);
}

/// Reset `slot`'s image to the power-on state.
pub fn reset_for(slot: usize) {
    reset(slot);
}
