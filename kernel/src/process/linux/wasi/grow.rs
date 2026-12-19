//! The kernel's side of a WASI program's `memory.grow`: the loader routed
//! every one to the `lazyos.memory_grow` import (`wasmprog::waits`), so a
//! WASI program's memory grows only here, from any of its threads, and
//! its uid is charged each page before the host adds it
//! (`arch::wasm::aspace::grow_program`). A program that grew unseen could
//! hold memory its quota refuses; one charged its declared maximum up
//! front could not share a quota with a few others (every app declares
//! 256 MiB and uses a few). The answer is the instruction's own: the old
//! size in pages, or -1 when the quota or the memory's maximum refused
//! (nothing charged then).

/// The routed call's number in the WASI gate, past the waits'
/// (`super::atomic`); the export is `arch::wasm::wasi::lazyos_memory_grow`.
pub(crate) const GROW: u64 = 0x103;

/// `memory.grow`'s -1, as the import's `i32`.
const REFUSED: u64 = u32::MAX as u64;

/// Grow the running program's memory by `pages` (the instruction's `i32`
/// operand, unsigned).
pub(super) fn call(pages: u64) -> u64 {
    let space = crate::arch::aspace::loaded();
    crate::arch::aspace::grow_program(space, pages as u32).map_or(REFUSED, u64::from)
}
