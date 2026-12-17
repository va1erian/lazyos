//! A mapping's state as the address-space seam reports it
//! (`arch::aspace::leaf`): what the neutral suite checks a page with, on any
//! backend that has leaves. The x86-64 entry bits behind it, and the walks
//! of the table hierarchy above a leaf, are `tests::x86::pte`.

pub(in crate::tests) use crate::mem::aspace::Kind as LeafKind;
use crate::mem::aspace::Leaf;
use crate::tests::*;

/// The present leaf mapping `va` in `table`, if any.
pub(in crate::tests) fn leaf_at(table: crate::mem::AddressSpace, va: u64) -> Option<Leaf> {
    crate::arch::aspace::leaf(table, va)
}

/// Physical frame backing `va` in `table`.
pub(in crate::tests) fn frame_of(table: crate::mem::AddressSpace, va: u64) -> Result<u64, String> {
    let leaf = leaf_at(table, va).ok_or_else(|| format!("no mapping for {va:#x}"))?;
    Ok(leaf.frame.as_u64())
}
