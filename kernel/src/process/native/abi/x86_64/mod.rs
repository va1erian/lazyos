//! The x86-64 native ABI: the native signal frame.

mod sigframe;

pub(crate) use sigframe::{decode, encode, FRAME_SIZE};
