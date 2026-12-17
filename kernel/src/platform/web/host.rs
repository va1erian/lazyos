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
    /// Sleep this Worker until the word at `addr` no longer holds
    /// `expected` and a notify reaches it (`Atomics.wait`, no timeout).
    #[link_name = "wait32"]
    fn host_wait32(addr: *const u32, expected: u32);
    /// Wake every Worker sleeping on the word at `addr` (`Atomics.notify`).
    #[link_name = "notify32"]
    fn host_notify32(addr: *const u32);
    /// Start a Worker for task `slot`: an instance on this memory, its stack
    /// below `frame`, entering `lazyos_thread(slot, frame, generation)`.
    #[link_name = "start_thread"]
    fn host_start_thread(slot: u32, frame: u32, generation: u32);
    /// End the Worker the host started for `slot` (it is parked).
    #[link_name = "end_thread"]
    fn host_end_thread(slot: u32);
    /// This Worker is done: the host ends it without returning here.
    #[link_name = "leave_thread"]
    fn host_leave_thread();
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

/// Sleep until `word` no longer holds `expected` (and is notified); returns
/// at once if it already does not.
pub fn wait(word: &AtomicU32, expected: u32) {
    // SAFETY: the import reads the word `word` names, a live static of the
    // shared memory, and blocks this Worker; it writes nothing.
    unsafe { host_wait32(word.as_ptr(), expected) }
}

/// Wake every Worker sleeping on `word`.
pub fn notify(word: &AtomicU32) {
    // SAFETY: as `wait`; the import only wakes the word's waiters.
    unsafe { host_notify32(word.as_ptr()) }
}

/// Start a Worker for task `slot` at the fresh context `frame`.
pub fn start_thread(slot: usize, frame: u32, generation: u32) {
    let slot = u32::try_from(slot).unwrap_or(u32::MAX);
    // SAFETY: the import only asks the host for a Worker; the new instance
    // waits for its turn before it touches memory.
    unsafe { host_start_thread(slot, frame, generation) }
}

/// End the Worker the host started for `slot`.
pub fn end_thread(slot: usize) {
    let slot = u32::try_from(slot).unwrap_or(u32::MAX);
    // SAFETY: the import only asks the host to end that Worker, which is
    // parked holding nothing.
    unsafe { host_end_thread(slot) }
}

/// This Worker leaves for good (its slot belongs to another task now).
pub fn leave_thread() -> ! {
    // SAFETY: the import throws to the Worker's host loop; the caller holds
    // no lock (it is parked).
    unsafe { host_leave_thread() };
    unreachable!("the host ends a Worker that leaves")
}

/// The index of the first suite case this run executes.
#[cfg_attr(not(lazyos_tests), allow(dead_code))]
pub fn resume_at() -> usize {
    // SAFETY: as `now_ns`.
    unsafe { host_first_case() as usize }
}
