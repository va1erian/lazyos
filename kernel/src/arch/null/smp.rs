//! S13, the CPUs, with none but the boot CPU behind them.

/// The prefix of the boot configuration's keys this seam reads.
pub const PREFIX: &str = "smp.";

/// Apply the `smp.` lines of the boot configuration.
pub fn apply_config(_text: &str) {
    unimplemented!()
}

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
    unimplemented!()
}

/// Start the other CPUs, each idle until [`schedule_all`].
pub fn start_all() {
    unimplemented!()
}

/// Let the started CPUs schedule.
pub fn schedule_all() {
    unimplemented!()
}

/// Stop every other CPU (a panic, a power-off).
pub fn stop_others() {
    unimplemented!()
}

/// Ask CPU `cpu` for `kind`.
#[inline(always)]
pub fn ipi(_cpu: usize, _kind: Ipi) {
    unimplemented!()
}

/// Serve the requests other CPUs left for this one.
#[inline(always)]
pub fn serve_pending() {
    unimplemented!()
}

/// The low physical page the CPUs' start code needs reserved, if any.
pub const START_PAGE: Option<u64> = None;
