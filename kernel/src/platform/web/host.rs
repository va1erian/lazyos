//! The host's functions: what the page (or Node) gives the kernel module as
//! its `lazyos` imports (`tools/wasm/host/kernel.mjs`). Each wrapper here is
//! the one place that calls its import; nothing else in the kernel names
//! the host.

use core::sync::atomic::AtomicU32;

#[link(wasm_import_module = "lazyos")]
extern "C" {
    /// Write `len` bytes at `ptr` to the console.
    #[link_name = "console_write"]
    fn host_console_write(ptr: *const u8, len: usize);
    /// The host's monotonic clock, in nanoseconds.
    #[link_name = "now_ns"]
    fn host_now_ns() -> u64;
    /// The host's wall clock, in Unix seconds.
    #[link_name = "wall_seconds"]
    fn host_wall_seconds() -> i64;
    /// 64 bits from the host's random generator.
    #[link_name = "random_u64"]
    fn host_random_u64() -> u64;
    /// Sleep this Worker for up to `ns` nanoseconds (`Atomics.wait`).
    #[link_name = "sleep"]
    fn host_sleep(ns: u64);
    /// The run is over: `code` 0 passed, anything else failed.
    #[link_name = "exit"]
    fn host_exit(code: u32);
    /// The index of the first suite case to run (a run resumed after a case
    /// that stopped the kernel).
    #[link_name = "first_case"]
    fn host_first_case() -> u32;
    /// Sleep this Worker until the word at `turn` holds `frame`, then
    /// swap it to 0 and return; leave instead (the Worker ends, never
    /// returning here) once the word at `generation_word` no longer holds
    /// `generation`. The loop runs in the host, so a Worker woken for
    /// another frame runs no WebAssembly.
    #[link_name = "take_turn"]
    fn host_take_turn(turn: *const u32, frame: u32, generation_word: *const u32, generation: u32);
    /// Wake every Worker sleeping on the word at `addr` (`Atomics.notify`).
    #[link_name = "notify32"]
    fn host_notify32(addr: *const u32);
    /// Run task `slot` on a Worker (a recycled one, or a new instance on this
    /// memory): its stack below `frame`, entering
    /// `lazyos_thread(slot, frame, generation)`.
    #[link_name = "start_thread"]
    fn host_start_thread(slot: u32, frame: u32, generation: u32);
    /// The Worker the host runs for `slot` is retired: it leaves its wait
    /// (the slot's word was notified) and the host may give it another task.
    #[link_name = "end_thread"]
    fn host_end_thread(slot: u32);
    /// The bytes of the boot volume the host holds for this run (0: none).
    #[link_name = "ramdisk_len"]
    fn host_ramdisk_len() -> u32;
    /// Copy the boot volume's first `len` bytes to `dst`.
    #[link_name = "ramdisk_read"]
    fn host_ramdisk_read(dst: *mut u8, len: u32);
    /// Compile the `len` module bytes at `module` (copied out first) and
    /// instantiate them on this Worker with `lazyos.syscall` bound to this
    /// instance's `syscall` export and nothing else. Returns 0 when done, 1
    /// when the module did not compile or instantiate.
    #[link_name = "load_program"]
    fn host_load_program(module: *const u8, len: u32) -> u32;
    /// Call the loaded program's `_start`. Returns 0 when it returned, 1
    /// when no program is loaded, 2 when the program trapped.
    #[link_name = "start_program"]
    fn host_start_program() -> u32;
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
}

/// Write `bytes` to the host's console.
pub fn write(bytes: &[u8]) {
    // SAFETY: the import reads `len` bytes at `ptr` of this memory, which
    // `bytes` holds, and keeps nothing.
    unsafe { host_console_write(bytes.as_ptr(), bytes.len()) }
}

/// The host's monotonic clock in nanoseconds.
pub fn now_ns() -> u64 {
    // SAFETY: the import takes nothing and returns a number.
    unsafe { host_now_ns() }
}

/// The host's wall clock in Unix seconds.
pub fn wall_clock() -> i64 {
    // SAFETY: as `now_ns`.
    unsafe { host_wall_seconds() }
}

/// 64 bits from the host's random generator.
pub fn random() -> u64 {
    // SAFETY: as `now_ns`.
    unsafe { host_random_u64() }
}

/// Park this Worker for up to `ns` nanoseconds; the host wakes it early
/// when something arrives for it (a doorbell, WA3).
pub fn sleep_ns(ns: u64) {
    // SAFETY: the import blocks and returns; it touches no memory.
    unsafe { host_sleep(ns) }
}

/// End the run with `code`.
pub fn finish(code: u32) {
    // A panic's tail may end without a newline: it reaches the log too.
    super::pio::flush_console();
    // SAFETY: the import records the code and stops the Worker.
    unsafe { host_exit(code) }
}

/// Park this Worker until `turn` names `frame`, and take the turn (the
/// word goes back to 0). A Worker whose `generation` word moves on first
/// leaves for good: the host unwinds it to its pool, or, with a program's
/// frames under the call, stops it there and ends it.
pub fn take_turn(turn: &AtomicU32, frame: u32, generation_word: &AtomicU32, generation: u32) {
    // SAFETY: the import reads and swaps the two words named, live statics
    // of the shared memory, with atomic operations, and blocks this Worker.
    // When it leaves it throws through this frame and runs no Rust drop,
    // which is sound because the caller (a parked Worker) holds nothing.
    unsafe { host_take_turn(turn.as_ptr(), frame, generation_word.as_ptr(), generation) }
}

/// Wake every Worker sleeping on `word`.
pub fn notify(word: &AtomicU32) {
    // SAFETY: the import only wakes the waiters of the word `word` names,
    // a live static of the shared memory; it writes nothing.
    unsafe { host_notify32(word.as_ptr()) }
}

/// Start a Worker for task `slot` at the fresh context `frame`.
pub fn start_thread(slot: usize, frame: u32, generation: u32) {
    let slot = u32::try_from(slot).unwrap_or(u32::MAX);
    // SAFETY: the import only asks the host for a Worker; the new instance
    // waits for its turn before it touches memory, and instantiating it
    // writes none (a shared memory's data segments are passive, laid once
    // by the first instance's `__wasm_init_memory`).
    unsafe { host_start_thread(slot, frame, generation) }
}

/// The Worker the host runs for `slot` is retired (`threads::retire`).
pub fn end_thread(slot: usize) {
    let slot = u32::try_from(slot).unwrap_or(u32::MAX);
    // SAFETY: the import only tells the host that Worker is retired; it
    // holds nothing and runs no kernel code again for this slot.
    unsafe { host_end_thread(slot) }
}

/// The index of the first suite case this run executes.
#[cfg_attr(not(lazyos_tests), allow(dead_code))]
pub fn resume_at() -> usize {
    // SAFETY: as `now_ns`.
    unsafe { host_first_case() as usize }
}

/// The bytes of the boot volume the host holds (0: none).
pub fn ramdisk_len() -> usize {
    // SAFETY: as `now_ns`.
    unsafe { host_ramdisk_len() as usize }
}

/// Copy the boot volume into `dst` (its first `dst.len()` bytes).
pub fn ramdisk_read(dst: &mut [u8]) {
    let len = u32::try_from(dst.len()).unwrap_or(u32::MAX);
    // SAFETY: the import writes at most `len` bytes at `dst`, which `dst`
    // holds, and keeps nothing.
    unsafe { host_ramdisk_read(dst.as_mut_ptr(), len) }
}

/// How a program the host ran on this Worker ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ran {
    /// `_start` returned.
    Returned,
    /// The module did not compile or instantiate.
    Refused,
    /// The program trapped.
    Trapped,
}

/// Load `module` as this Worker's program (see the import); false when it
/// did not compile or instantiate. The host keeps a copy: `module` may go
/// before the program runs.
pub fn load_program(module: &[u8]) -> bool {
    let Ok(len) = u32::try_from(module.len()) else {
        return false;
    };
    // SAFETY: the import copies `len` bytes at `module`, which `module`
    // holds, before it compiles them, and keeps no pointer into them. It
    // runs no program code (a start section is refused by the loader).
    unsafe { host_load_program(module.as_ptr(), len) == 0 }
}

/// Run the program `load_program` loaded on this Worker (see the import).
pub fn start_program() -> Ran {
    // SAFETY: the import calls the program's `_start`, which enters the
    // kernel only through the `syscall` export; it takes no pointer.
    match unsafe { host_start_program() } {
        0 => Ran::Returned,
        1 => Ran::Refused,
        _ => Ran::Trapped,
    }
}

/// Let go of the program that ran on this Worker: its memory (up to
/// 1 GiB) goes with it, now rather than when the Worker is next reused.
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

/// Grow this Worker's program memory to at least `bytes`.
pub fn user_grow(bytes: u64) -> bool {
    // SAFETY: as `now_ns`: the import grows a memory the kernel's does not
    // share.
    unsafe { host_user_grow(bytes) == 0 }
}
