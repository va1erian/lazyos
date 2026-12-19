//! Program memories (stage WA2b, docs/arch-abstraction-plan.md 5.2).
//!
//! A program runs on its task's Worker with a WebAssembly memory of its
//! own, which the kernel's memory does not contain: its address space is a
//! handle whose table stays empty, marked with the module it runs
//! ([`attach`]). A user address in such a space is an offset of that
//! memory, and every byte the kernel reads or writes there goes through the
//! host on the program's own Worker (`platform::host::user_read`,
//! `user_write`): the kernel touches a task's memory only on that task's
//! thread. On any other Worker (another task's, a kernel thread's) the
//! space has no pages at all, so the user-pointer checks refuse the range
//! there rather than reach the wrong memory.
//!
//! The memory's size is the host's to report, not a number the kernel keeps:
//! it grows up to the maximum the loader allowed (`image::load_module`),
//! and it never shrinks. Every check asks the host for the size, in 64
//! bits, before an offset is narrowed to 32.
//!
//! What its uid is charged ([`attach`], [`settle`]): a native program
//! grows its memory itself (`memory.grow`, which no call sees), so the
//! loader charged its whole maximum (64 MiB at most) and its growth is
//! inside it. A WASI program's every `memory.grow` was routed to the
//! kernel ([`grow_pages`]), so it is charged what its memory is: the
//! initial size at load, then each growth, its own or a buffer copy's
//! ([`append`]), before the host adds it.

use super::spaces::SPACES;
use super::AddressSpace;
use crate::mem::aspace::{Kind, Leaf, Prot};
use crate::mem::{PhysAddr, UserAddr};
use crate::platform::host;
use alloc::sync::Arc;
use alloc::vec::Vec;
use wasmprog::Program;

/// The frame a program page reports: one past the kernel's memory, so a
/// caller that took it for a frame of the kernel's memory and reached
/// through it would trap at once rather than read another task's bytes.
/// Only the copy seams below touch program pages.
const PROGRAM_FRAME: PhysAddr = PhysAddr::new(super::super::layout::MEMORY_BYTES);

/// Make `space`, fresh and empty, the memory of the program `module` runs
/// (the loader found it to be `program`), for whose first `charged` bytes
/// (a native program's maximum, a WASI program's initial size) the loader
/// charged its uid; false when it is not a live, empty space.
pub fn attach(space: AddressSpace, module: Arc<Vec<u8>>, program: Program, charged: u64) -> bool {
    SPACES.lock().set_module(space, module, program, charged)
}

/// The contract program `space`'s module passed, while the space lives.
pub fn kind(space: AddressSpace) -> Option<wasmprog::Kind> {
    SPACES.lock().program(space).map(|program| program.kind)
}

/// Whether `space` is the memory of a WASI program with an entry for its
/// threads (`wasi_thread_start`), started by its first task: a new task
/// on it is one of its threads (stage WA4b).
pub fn threads(space: AddressSpace) -> bool {
    SPACES.lock().started_threads(space)
}

/// The module of the program whose memory `space` is.
#[cfg(lazyos_tests)]
pub fn module(space: AddressSpace) -> Option<Arc<Vec<u8>>> {
    SPACES.lock().module(space).cloned()
}

/// The pages `space`'s program memory may grow to, as the loader capped
/// them, for the suite.
#[cfg(lazyos_tests)]
pub fn max_pages(space: AddressSpace) -> Option<u32> {
    SPACES
        .lock()
        .program(space)
        .map(|program| program.max_pages)
}

/// The module to run on `space`, and what the loader found it to be, for
/// the first task that runs it only.
pub fn start(space: AddressSpace) -> Option<(Arc<Vec<u8>>, Program)> {
    SPACES.lock().start(space)
}

/// Whether `space` is a program's memory.
pub(super) fn is_program(space: AddressSpace) -> bool {
    SPACES.lock().is_program(space)
}

/// Whether `space` is the memory of the program on the Worker running now:
/// the one memory the `user_*` imports reach.
pub fn is_here(space: AddressSpace) -> bool {
    super::super::threads::own_program() == Some(space)
}

/// The page at `va` of `space`, if `space` is a program's memory: a
/// read-write user page while `va` is inside the memory of the program on
/// this Worker, none otherwise (including on any other Worker). `None` when
/// `space` is not a program's memory (its table answers).
pub(super) fn page(space: AddressSpace, va: u64) -> Option<Option<Leaf>> {
    if !is_program(space) {
        return None;
    }
    if !is_here(space) || va >= host::user_bytes() {
        return Some(None);
    }
    let prot = Prot {
        write: true,
        exec: false,
        user: true,
    };
    Some(Some(Leaf::new(PROGRAM_FRAME, prot, Kind::Anon)))
}

/// The 32-bit offset of `[addr, addr + len)` when the range is inside the
/// memory of the program on this Worker (checked in 64 bits first).
fn offset(addr: UserAddr, len: usize) -> Option<u32> {
    let end = addr.as_u64().checked_add(len as u64)?;
    if end > host::user_bytes() {
        return None;
    }
    u32::try_from(addr.as_u64()).ok()
}

/// Whether the running space is the memory of this Worker's program; a
/// program space of another Worker here is a kernel bug (its pages are
/// refused before any copy, `page`).
pub(super) fn loaded_here() -> bool {
    let space = super::loaded();
    if !is_program(space) {
        return false;
    }
    assert!(
        is_here(space),
        "{space:?} is another Worker's program memory: its pages were refused"
    );
    true
}

/// Copy `len` bytes of this Worker's program memory at `src` to `dst`.
///
/// # Safety
///
/// `dst` is valid for writes of `len` bytes (possibly uninitialized);
/// `user_ptr` checked the range.
pub(super) unsafe fn copy_in(src: UserAddr, dst: *mut u8, len: usize) {
    if len == 0 {
        return;
    }
    // No slice over `dst`: it may be a `Vec`'s uninitialized capacity.
    // SAFETY: the caller's contract: `dst` takes `len` bytes.
    let done = offset(src, len).is_some_and(|at| unsafe { host::user_read(dst, at, len) });
    assert!(
        done,
        "program memory {:#x}+{len} vanished after its check",
        src.as_u64()
    );
}

/// Copy `src` to this Worker's program memory at `dst`.
pub(super) fn copy_out(dst: UserAddr, src: &[u8]) {
    if src.is_empty() {
        return;
    }
    let done = offset(dst, src.len()).is_some_and(|at| host::user_write(at, src));
    assert!(
        done,
        "program memory {:#x}+{} vanished after its check",
        dst.as_u64(),
        src.len()
    );
}

/// Charge the uid of the task running now for the memory the program on
/// this Worker has past what it was charged: called at every gate entry
/// and when the program ends. A native program's growth is inside the
/// maximum the loader charged, and a WASI program's is charged as it
/// grows ([`grow_pages`], [`append`]), so this charges nothing unless a
/// memory grew past its charge unseen; kept as the check that none did.
/// False when the quota refuses: the
/// program must end, and the growth is charged past the limit all the
/// same (the memory stays in the host until the task is reaped, which
/// refunds it), so a uid that leaves such programs unreaped is refused its
/// next charge.
pub fn settle(space: AddressSpace) -> bool {
    // One lock on the path every syscall takes: `None` for a space that
    // is not a program's.
    let Some(charged) = SPACES.lock().charged(space) else {
        return true;
    };
    if !is_here(space) {
        return true;
    }
    let have = host::user_bytes();
    let delta = have.saturating_sub(charged);
    if delta == 0 {
        return true;
    }
    let slot = crate::task::current();
    let fits =
        crate::quota::charge_for_slot(slot, crate::quota::Resource::UserMemory, delta).is_ok();
    // Past the limit: a record the heap cannot keep leaves it uncharged.
    if fits || crate::quota::force_charge_for_slot(slot, delta).is_ok() {
        SPACES.lock().set_charged(space, have);
    }
    fits
}

/// Make sure the memory of `space`, the program on this Worker, reaches
/// `end`: the heap's break moved there (`sbrk`). True for a space that is
/// not a program's (its table is filled on demand); false when the program
/// is not this Worker's, the quota refused, or the host did (its declared
/// maximum).
pub fn grow(space: AddressSpace, end: u64) -> bool {
    if !is_program(space) {
        return true;
    }
    // A WASI program's libc grows the memory at its end (`memory.grow`,
    // from any of its threads, through `grow_pages`): no break of the
    // kernel's may move over what it holds.
    if grows_itself(space) || !is_here(space) || !settle(space) {
        return false;
    }
    // A program's memory never shrinks, so what it is charged is its
    // high-water mark (a native program's maximum from the start,
    // `image::load_module`): only bytes past what it was charged are
    // charged, before the host grows it (`sbrk` charges nothing here,
    // `charges_growth`). Settled just above, so it is charged for `have`
    // at least.
    let have = host::user_bytes();
    let charged = SPACES.lock().charged(space).unwrap_or(have).max(have);
    let want = end.checked_next_multiple_of(WASM_PAGE).unwrap_or(u64::MAX);
    let delta = want.saturating_sub(charged);
    let slot = crate::task::current();
    if delta > 0
        && crate::quota::charge_for_slot(slot, crate::quota::Resource::UserMemory, delta).is_err()
    {
        return false;
    }
    // Always asked of the host: it refuses a program that grew its memory
    // itself (those bytes are the program's, and a break moved over them
    // would hand them out twice).
    if !host::user_grow(end) {
        if delta > 0 {
            crate::quota::release_for_slot(slot, crate::quota::Resource::UserMemory, delta);
        }
        return false;
    }
    SPACES.lock().set_charged(space, charged + delta);
    true
}

/// A WebAssembly memory page.
const WASM_PAGE: u64 = 64 << 10;

/// Whether `space` is the memory of a program that grows it itself, so
/// that the kernel's copies go at its end ([`append`]) rather than at a
/// heap break: a WASI program's (its libc's `malloc` calls `memory.grow`).
pub fn grows_itself(space: AddressSpace) -> bool {
    kind(space) == Some(wasmprog::Kind::Wasi)
}

/// Grow the memory of `space`, the program on this Worker, by `len` bytes
/// at its end: where the new bytes start and how many there are (`len`
/// rounded up to a WebAssembly page). One host `memory.grow`, atomic
/// against the program's own, so the range is no one else's: the
/// program's next `memory.grow` starts past it. `None` when the memory's
/// maximum (or the quota) refuses, nothing charged.
///
/// Charged as [`grow`] charges: the bytes past what the space was charged,
/// before the host grows it. A WASI program's memory was charged its
/// size, grown only here ([`grow_pages`] goes through this too), so that
/// is all `bytes`: a buffer copy and the program's own growth are charged
/// alike, one rule for all growth of a program memory.
pub fn append(space: AddressSpace, len: u64) -> Option<(u64, u64)> {
    if !is_program(space) || !is_here(space) || !settle(space) {
        return None;
    }
    let bytes = len.checked_next_multiple_of(WASM_PAGE)?;
    let have = host::user_bytes();
    let charged = SPACES.lock().charged(space).unwrap_or(have).max(have);
    let delta = have.checked_add(bytes)?.saturating_sub(charged);
    let slot = crate::task::current();
    if delta > 0
        && crate::quota::charge_for_slot(slot, crate::quota::Resource::UserMemory, delta).is_err()
    {
        return None;
    }
    let Some(start) = host::user_append(bytes) else {
        if delta > 0 {
            crate::quota::release_for_slot(slot, crate::quota::Resource::UserMemory, delta);
        }
        return None;
    };
    // A sibling thread the deadline timer took in its own code may still
    // be running it, but it grows the memory only through the kernel
    // (`grow_pages`), for which it waits for the CPU this call holds: the
    // memory is `have + bytes` now.
    SPACES.lock().set_charged(space, charged + delta);
    Some((start, bytes))
}

/// `memory.grow` of the WASI program on this Worker by `pages`, as the
/// loader routed it (`wasmprog::waits::GROW`): the memory's old size in
/// pages, or `None` (the instruction's -1) when the quota or its maximum
/// refused, nothing charged. Grown at its end as a copy is ([`append`]),
/// one `grow` atomic against its threads'; 0 pages answers the size.
pub fn grow_pages(space: AddressSpace, pages: u32) -> Option<u32> {
    if !grows_itself(space) || !is_here(space) {
        return None;
    }
    if pages == 0 {
        return u32::try_from(host::user_bytes() / WASM_PAGE).ok();
    }
    let (start, _) = append(space, u64::from(pages) * WASM_PAGE)?;
    u32::try_from(start / WASM_PAGE).ok()
}

/// Whether growing `space`'s memory charges the quota itself
/// ([`grow`]): a program's memory does, its high-water mark; `sbrk` then
/// does not charge its growth.
pub fn charges_growth(space: AddressSpace) -> bool {
    is_program(space)
}
