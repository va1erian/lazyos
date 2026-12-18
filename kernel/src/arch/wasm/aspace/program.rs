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
//! the module may grow it itself, up to the maximum the loader allowed
//! (`image::load_module`), and it never shrinks. Every check asks the host
//! for the size, in 64 bits, before an offset is narrowed to 32.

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
/// (the loader found it to be `program`), whose first `charged` bytes (its
/// initial pages) the loader charged; false when it is not a live, empty
/// space.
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
/// this Worker grew by itself (`memory.grow`, which no syscall sees) since
/// it was last charged: called at every gate entry and when the program
/// ends. False when the quota refuses: the program must end, and the
/// growth is charged past the limit all the same (the memory stays in the
/// host until the task is reaped, which refunds it), so a uid that leaves
/// such programs unreaped is refused its next charge.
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
    // A WASI program's libc grows the memory itself (`memory.grow`, from
    // any of its threads): no break of the kernel's may move over it.
    if grows_itself(space) || !is_here(space) || !settle(space) {
        return false;
    }
    // A program's memory never shrinks, so what it is charged is its
    // high-water mark: the bytes it grows by, in whole 64 KiB pages,
    // charged before the host grows it (`sbrk` charges nothing here,
    // `charges_growth`). Settled just above, so it is charged for `have`.
    let have = host::user_bytes();
    let want = end.checked_next_multiple_of(WASM_PAGE).unwrap_or(u64::MAX);
    let delta = want.saturating_sub(have);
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
    SPACES.lock().set_charged(space, have + delta);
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
/// at its end, in whole WebAssembly pages charged to the running task's
/// uid first: where the new bytes start and how many there are (`len`
/// rounded up to a page). One host `memory.grow`, atomic against the
/// program's own, so the range is no one else's: the program's next
/// `memory.grow` starts past it. `None` when the quota or the memory's
/// maximum refuses (nothing charged).
pub fn append(space: AddressSpace, len: u64) -> Option<(u64, u64)> {
    if !is_program(space) || !is_here(space) || !settle(space) {
        return None;
    }
    let bytes = len.checked_next_multiple_of(WASM_PAGE)?;
    let slot = crate::task::current();
    crate::quota::charge_for_slot(slot, crate::quota::Resource::UserMemory, bytes).ok()?;
    let Some(start) = host::user_append(bytes) else {
        crate::quota::release_for_slot(slot, crate::quota::Resource::UserMemory, bytes);
        return None;
    };
    // The charge moves by what was added. A sibling thread the deadline
    // timer took in its own code may still be running it and growing the
    // memory itself (WA2c: a Worker cannot be paused): what it added since
    // the settle above is charged at the next settle, never twice.
    let mut spaces = SPACES.lock();
    let charged = spaces.charged(space).unwrap_or(0);
    spaces.set_charged(space, charged.saturating_add(bytes));
    Some((start, bytes))
}

/// Whether growing `space`'s memory charges the quota itself
/// ([`grow`]): a program's memory does, its high-water mark; `sbrk` then
/// does not charge its growth.
pub fn charges_growth(space: AddressSpace) -> bool {
    is_program(space)
}
