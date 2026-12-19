//! The host's functions for a task's program (stages WA2b and WA4): its
//! module compiled, run and dropped, its memory read, written, synced and
//! grown, its threads given the program. Split from `host.rs` by
//! responsibility; the same rule holds: each wrapper is the one place
//! that calls its import.

#[link(wasm_import_module = "lazyos")]
extern "C" {
    /// Copy the `len` module bytes at `module` for this Worker's program,
    /// of `wasi` 0 (native) or 1 (WASI, its shared memory of `min_pages` to
    /// `max_pages` made now). Returns 0 when done, 1 when the memory was
    /// refused. Neither compiles nor runs program code.
    #[link_name = "load_program"]
    fn host_load_program(
        module: *const u8,
        len: u32,
        wasi: u32,
        min_pages: u32,
        max_pages: u32,
    ) -> u32;
    /// Compile and instantiate the loaded program (a native one's
    /// `lazyos.syscall` bound to this instance's `syscall` export, a WASI
    /// one's imports to its `wasi_<name>` exports and that gate, nothing
    /// else), which runs its start function, then call its `_start`: all of
    /// it program code. Returns 0 when `_start` returned, 1 when no program
    /// is loaded or it did not compile or instantiate, 2 when the program
    /// trapped.
    #[link_name = "start_program"]
    fn host_start_program() -> u32;
    /// Hand this Worker's compiled program and its memory to the Worker
    /// the host will start for thread `slot` of it (stage WA4b): sent in
    /// the run's order, so the host has it before that Worker starts. Only
    /// from a call of the program's, so after its compile.
    #[link_name = "share_program"]
    fn host_share_program(slot: u32);
    /// Instantiate the program shared with this Worker for its task on the
    /// program's memory and call `wasi_thread_start(tid, arg)`. Returns as
    /// `start_program` does (1 when none was shared).
    #[link_name = "start_thread_program"]
    fn host_start_thread_program(tid: u32, arg: u32) -> u32;
    /// Let go of this Worker's program and its memory, once it has ended.
    #[link_name = "drop_program"]
    fn host_drop_program();
    /// The bytes of this Worker's program memory now (0: no program).
    #[link_name = "user_bytes"]
    fn host_user_bytes() -> u64;
    /// Copy `len` bytes at offset `src` of this Worker's program memory to
    /// `dst`; 0 when done, nonzero (nothing copied) when out of its bounds.
    #[link_name = "user_read"]
    fn host_user_read(dst: *mut u8, src: u32, len: u32) -> u32;
    /// Copy `len` bytes at `src` to offset `dst` of this Worker's program
    /// memory; as `user_read`.
    #[link_name = "user_write"]
    fn host_user_write(dst: u32, src: *const u8, len: u32) -> u32;
    /// Grow this Worker's program memory to at least `bytes`; 0 when done.
    #[link_name = "user_grow"]
    fn host_user_grow(bytes: u64) -> u32;
    /// Sync the `count` pages at offset `va` of this Worker's program
    /// memory with the frames listed at `frames` (`count` addresses, each
    /// at its address plus `offset` in this memory): copy each page that
    /// differs to its frame (`push` nonzero), or every frame to its page.
    /// 0 when nothing differed, 1 when a page did (a push), 2 (nothing
    /// done) when the pages are not inside the program's memory.
    #[link_name = "user_sync"]
    fn host_user_sync(va: u32, frames: *const u64, count: u32, offset: u64, push: u32) -> u32;
    /// Grow this Worker's program memory by at least `bytes` at its end, in
    /// one `memory.grow` (atomic against the program's own): the offset
    /// where the new bytes start, or `u64::MAX` when the memory cannot grow
    /// that far. The program's own size record is left as it was.
    #[link_name = "user_append"]
    fn host_user_append(bytes: u64) -> u64;
}

/// How a program the host ran on this Worker ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ran {
    /// `_start` (a thread's `wasi_thread_start`) returned.
    Returned,
    /// The module did not compile or instantiate (or none was loaded).
    Refused,
    /// The program trapped.
    Trapped,
}

/// Load `module`, which the loader found to be `program`, as this Worker's
/// program (see the import); false when its memory was refused. The host
/// keeps a copy, compiled when the program starts (`start_program`):
/// `module` may go before then.
pub fn load_program(module: &[u8], program: wasmprog::Program) -> bool {
    let Ok(len) = u32::try_from(module.len()) else {
        return false;
    };
    let wasi = u32::from(program.kind == wasmprog::Kind::Wasi);
    // SAFETY: the import copies `len` bytes at `module`, which `module`
    // holds, and keeps no pointer into them. It runs no program code: the
    // compile and instantiation are `start_program`'s.
    unsafe {
        host_load_program(
            module.as_ptr(),
            len,
            wasi,
            program.min_pages,
            program.max_pages,
        ) == 0
    }
}

/// Run the program `load_program` loaded on this Worker (see the import).
pub fn start_program() -> Ran {
    // SAFETY: the import compiles and instantiates the program and calls
    // its `_start`, which enter the kernel only through the `syscall`,
    // `wasi_*`, `lazyos_atomic_*` and `lazyos_memory_grow` exports; it takes no pointer.
    ran(unsafe { host_start_program() })
}

/// Share this Worker's program with the Worker of its new thread `slot`.
pub fn share_program(slot: usize) {
    let slot = u32::try_from(slot).unwrap_or(u32::MAX);
    // SAFETY: as `now_ns`: the import only posts the host's own objects.
    unsafe { host_share_program(slot) }
}

/// Run thread `tid` of the program shared with this Worker (see the
/// import).
pub fn start_thread_program(tid: u32, arg: u32) -> Ran {
    // SAFETY: as `start_program`: program code from `wasi_thread_start`.
    ran(unsafe { host_start_thread_program(tid, arg) })
}

/// The answer of a program's run.
fn ran(code: u32) -> Ran {
    match code {
        0 => Ran::Returned,
        1 => Ran::Refused,
        _ => Ran::Trapped,
    }
}

/// Let go of the program that ran on this Worker: its memory (up to
/// 256 MiB) goes with it, now rather than when the Worker is next reused.
pub fn drop_program() {
    // SAFETY: as `now_ns`: the import takes and returns nothing.
    unsafe { host_drop_program() }
}

/// The bytes of this Worker's program memory (0: none).
pub fn user_bytes() -> u64 {
    // SAFETY: as `now_ns`.
    unsafe { host_user_bytes() }
}

/// Copy `len` bytes of program memory at `src` to `dst`; false (nothing
/// copied) when the range is not inside it.
///
/// # Safety
///
/// `dst` is valid for writes of `len` bytes (it may be uninitialized: the
/// host writes it, never reads it).
pub unsafe fn user_read(dst: *mut u8, src: u32, len: usize) -> bool {
    let Ok(len) = u32::try_from(len) else {
        return false;
    };
    // SAFETY: the caller's contract: `dst` takes `len` bytes; the import
    // writes at most those and checks the program side's range itself.
    unsafe { host_user_read(dst, src, len) == 0 }
}

/// Copy `src` into program memory at `dst`; false (nothing copied) when the
/// range is not inside it.
pub fn user_write(dst: u32, src: &[u8]) -> bool {
    let Ok(len) = u32::try_from(src.len()) else {
        return false;
    };
    // SAFETY: the import reads `len` bytes at `src`, which `src` holds; it
    // checks the program side's range itself.
    unsafe { host_user_write(dst, src.as_ptr(), len) == 0 }
}

/// Sync the copy at `va` of this Worker's program memory with `frames`,
/// whose kernel views are each frame plus `offset` (see the import): a push
/// (`push`) or a pull. Whether a pushed page differed; `None` (nothing
/// done) when the copy is not inside the program's memory.
pub fn user_sync(
    va: u64,
    frames: &[crate::mem::PhysAddr],
    offset: u64,
    push: bool,
) -> Option<bool> {
    let va = u32::try_from(va).ok()?;
    let count = u32::try_from(frames.len()).ok()?;
    // SAFETY: `PhysAddr` is a transparent `u64`, so the import reads
    // `count` addresses from the slice; it reads and writes only the
    // frames' pages, which the caller holds (a buffer it keeps under the
    // registry's lock), and the program's pages, which it checks itself.
    let done =
        unsafe { host_user_sync(va, frames.as_ptr().cast(), count, offset, u32::from(push)) };
    match done {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

/// Grow this Worker's program memory to at least `bytes`.
pub fn user_grow(bytes: u64) -> bool {
    // SAFETY: as `now_ns`: the import grows a memory the kernel's does not
    // share.
    unsafe { host_user_grow(bytes) == 0 }
}

/// Grow this Worker's program memory at its end by at least `bytes`: where
/// the new bytes start, or `None` when it cannot grow that far.
pub fn user_append(bytes: u64) -> Option<u64> {
    // SAFETY: as `user_grow`: the import grows a memory the kernel's does
    // not share, and takes no pointer.
    let start = unsafe { host_user_append(bytes) };
    (start != u64::MAX).then_some(start)
}
