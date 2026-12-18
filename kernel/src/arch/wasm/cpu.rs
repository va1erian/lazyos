//! S3 and S14 on WebAssembly: one CPU (the Worker the kernel runs on), its
//! state in a static, and entropy from the host's generator.

use crate::percpu::Cpu;
use core::sync::atomic::Ordering;

/// The most CPUs the kernel runs on: one. Since WA2a every task has a
/// Worker of its own, but one at a time holds the CPU (the baton,
/// `threads`); Workers that run in parallel (`HOST_THREADS` true) are WA4b's
/// (docs/arch-abstraction-plan.md 5.2).
pub const MAX_CPUS: usize = 1;

/// The one CPU's state.
static CPU: Cpu = Cpu::ZERO;

/// S3: this CPU's own state.
#[inline(always)]
pub fn local() -> &'static Cpu {
    &CPU
}

/// S3: the state of CPU `index` (`None` past [`MAX_CPUS`]).
#[inline(always)]
pub fn area(index: usize) -> Option<&'static Cpu> {
    (index == 0).then_some(&CPU)
}

/// Make the boot CPU's state addressable: install its sentinels.
pub fn init_local() {
    CPU.install_sentinels();
    CPU.set_index(0);
    CPU.online.store(true, Ordering::Release);
}

/// S3: this CPU's index.
#[inline(always)]
pub fn id() -> u32 {
    0
}

/// The clock line: the host's clock is the counter (`time`).
pub fn report_clock() {
    crate::serial_println!("cpu: WebAssembly, host clock in nanoseconds");
}

/// How this CPU ran since the previous call: the host does not say.
#[cfg_attr(not(lazyos_perf), allow(dead_code))]
pub fn clock_interval() -> Option<ClockInterval> {
    None
}

/// One [`clock_interval`] reading.
#[derive(Clone, Copy, Debug)]
#[cfg_attr(not(lazyos_perf), allow(dead_code))]
pub struct ClockInterval {
    pub mhz: u64,
    pub busy_permille: u64,
    pub ms: u64,
}

/// One past the highest physical address: the end of the linear memory.
pub fn phys_limit() -> u64 {
    super::layout::MEMORY_BYTES
}

/// The host is not a hypervisor, but it is not a machine either: timing
/// is as loose as under one, so say yes.
pub fn under_hypervisor() -> bool {
    true
}

/// S14: 64 bits from the host's random generator.
pub fn hw_random() -> Option<u64> {
    Some(crate::platform::host::random())
}
