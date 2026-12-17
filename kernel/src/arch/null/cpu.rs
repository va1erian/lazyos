//! S3 and S14: this CPU's state, its features and its entropy, with no CPU
//! behind them.

use crate::percpu::Cpu;

/// The most CPUs the kernel runs on.
pub const MAX_CPUS: usize = 64;

/// S3: this CPU's own state.
#[inline(always)]
pub fn local() -> &'static Cpu {
    unimplemented!()
}

/// S3: the state of CPU `index` (`None` past [`MAX_CPUS`]).
#[inline(always)]
pub fn area(_index: usize) -> Option<&'static Cpu> {
    unimplemented!()
}

/// Make the boot CPU's state addressable.
pub fn init_local() {
    unimplemented!()
}

/// S3: this CPU's index.
#[inline(always)]
pub fn id() -> u32 {
    local().index()
}

/// Print the CPU's clock diagnostic line once at boot.
pub fn report_clock() {
    unimplemented!()
}

/// How this CPU ran since the previous call; `None` where it cannot say.
#[cfg_attr(not(lazyos_perf), allow(dead_code))]
pub fn clock_interval() -> Option<ClockInterval> {
    unimplemented!()
}

/// One [`clock_interval`] reading.
#[derive(Clone, Copy, Debug)]
#[cfg_attr(not(lazyos_perf), allow(dead_code))]
pub struct ClockInterval {
    pub mhz: u64,
    pub busy_permille: u64,
    pub ms: u64,
}

/// One past the highest physical address this CPU can address.
pub fn phys_limit() -> u64 {
    unimplemented!()
}

/// Whether the kernel runs under a hypervisor.
pub fn under_hypervisor() -> bool {
    unimplemented!()
}

/// S14: 64 bits from the CPU's random source, `None` without one.
pub fn hw_random() -> Option<u64> {
    unimplemented!()
}
