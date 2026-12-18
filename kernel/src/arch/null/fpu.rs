//! Per-task floating-point and vector state (S7), with no registers behind
//! it: [`FpState`] is empty and every operation is `unimplemented!()`.

/// The smallest image a signal frame may hand back.
pub const MIN_IMAGE: usize = 0;
/// The alignment an image in user memory needs.
pub const IMAGE_ALIGN: usize = 16;

/// One task's register image.
#[derive(Clone, Copy)]
pub struct FpState;

impl FpState {
    /// An empty image.
    pub const ZERO: FpState = FpState;

    /// Replace quadword `index` of the image (the contract suite's marker).
    #[cfg(lazyos_tests)]
    pub fn set_word(&mut self, _index: usize, _value: u64) {
        unimplemented!()
    }

    /// Whether the two images restore the same registers.
    #[cfg(lazyos_tests)]
    pub fn same_state(&self, _other: &FpState) -> bool {
        unimplemented!()
    }
}

/// Bytes of the image a signal frame carries and a switch writes.
#[cfg(lazyos_tests)]
pub fn state_size() -> usize {
    unimplemented!()
}

/// Save the live registers into `slot`'s area (the switch, leaving).
pub(crate) fn save(_slot: usize) {
    unimplemented!()
}

/// Load `slot`'s area into the live registers (the switch, entering).
pub(crate) fn restore(_slot: usize) {
    unimplemented!()
}

/// Give `slot` the power-on state (a new task).
pub(crate) fn reset(_slot: usize) {
    unimplemented!()
}

/// Give `slot` the live registers of the task creating it (`fork`, a thread).
pub(crate) fn inherit_live(_slot: usize) {
    unimplemented!()
}

/// Reset the running task's state, live registers included (`exec`).
pub(crate) fn reset_live(_slot: usize) {
    unimplemented!()
}

/// The registers of `slot` now (a signal frame).
pub fn capture(_slot: usize) -> FpState {
    unimplemented!()
}

/// Make `image` the registers of `slot` (`rt_sigreturn`).
pub fn load(_slot: usize, _image: &FpState) {
    unimplemented!()
}

/// Reset `slot`'s registers to the power-on state.
pub fn reset_for(_slot: usize) {
    unimplemented!()
}
