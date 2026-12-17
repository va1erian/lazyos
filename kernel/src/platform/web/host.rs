//! The host's functions: what the page (or Node) gives the kernel module as
//! its `lazyos` imports (`tools/wasm/host/kernel.mjs`). Each wrapper here is
//! the one place that calls its import; nothing else in the kernel names
//! the host.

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

/// The index of the first suite case this run executes.
#[cfg_attr(not(lazyos_tests), allow(dead_code))]
pub fn resume_at() -> usize {
    // SAFETY: as `now_ns`.
    unsafe { host_first_case() as usize }
}
