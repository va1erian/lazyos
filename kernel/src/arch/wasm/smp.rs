//! S13 on WebAssembly: one CPU. Each task has a Worker of its own (WA2a),
//! but one at a time holds the CPU (`threads`, the baton of 5.2); Workers
//! in parallel, and so more than one CPU, are WA4b's.

/// The prefix of the boot configuration's keys this seam reads.
pub const PREFIX: &str = "smp.";

/// The `smp.` lines change nothing with one CPU.
pub fn apply_config(_text: &str) {}

/// What one CPU asks of another.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ipi {
    /// Run your preemption point now.
    Preempt,
    /// Print your hang report, whatever you are doing.
    #[cfg_attr(not(lazyos_smp), allow(dead_code))]
    Report,
}

/// CPUs online (the boot CPU included).
#[inline(always)]
pub fn count() -> usize {
    1
}

/// No other CPU to start.
pub fn start_all() {
    crate::serial_println!("smp: 1 CPU (WebAssembly, one Worker)");
}

/// No other CPU to let schedule.
pub fn schedule_all() {}

/// No other CPU to stop.
pub fn stop_others() {}

/// There is no other CPU to ask.
#[inline(always)]
pub fn ipi(_cpu: usize, _kind: Ipi) {}

/// Nothing is ever left for this CPU.
#[inline(always)]
pub fn serve_pending() {}

/// No start code needs a low page.
pub const START_PAGE: Option<u64> = None;

/// Run `job(arg)` on CPU `index`: this one, at once; `None` for any other.
#[cfg(lazyos_tests)]
pub fn run_on(index: usize, job: fn(u64) -> u64, arg: u64) -> Option<u64> {
    (index == 0).then(|| job(arg))
}

/// No other CPU to let schedule.
#[cfg(lazyos_tests)]
pub fn start_aps_for_test() -> bool {
    false
}

/// No other CPU serves flushes.
#[cfg(lazyos_tests)]
pub fn flushes_served(_cpu: usize) -> u64 {
    0
}
