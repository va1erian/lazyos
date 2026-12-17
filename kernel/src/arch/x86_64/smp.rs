//! S13, the CPUs (docs/arch-abstraction-plan.md section 3.2): how many run,
//! starting them, and what one CPU asks of another. Neutral code names only
//! this; the x86-64 mechanism behind it (the MADT's APIC IDs, INIT-SIPI, the
//! trampoline, the TSC gates, the vectors and the ICR) is `mp` and `lapic`.
//!
//! What another backend implements here: an arm64 board starts a CPU with
//! PSCI and sends [`Ipi`]s as GIC SGIs; a single-CPU host answers
//! [`count`] with 1, starts nothing and never sends.

pub use super::mp::{apply_config, PREFIX};
#[cfg(lazyos_tests)]
#[cfg_attr(not(lazyos_smp), allow(unused_imports))]
pub use super::mp::{bring_up_for_test, finish_on, run_on, start_aps_for_test, start_on};

/// What one CPU asks of another.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ipi {
    /// Run your preemption point now: a wake made a task more deserving of
    /// that CPU (its `need_resched` is set by the sender). Only to a CPU
    /// that schedules (`task::idle::scheduling`). x86-64: the kick vector.
    Preempt,
    /// Print your hang report, whatever you are doing (`task::diag`), even
    /// spinning with interrupts off: the entry lock's watchdog asks the
    /// holder. x86-64: an NMI.
    #[cfg_attr(not(lazyos_smp), allow(dead_code))]
    Report,
}

/// CPUs online (the boot CPU included; 1 until the others came up).
#[inline(always)]
pub fn count() -> usize {
    super::mp::online_cpus()
}

/// Start the other CPUs the machine has and the configuration allows
/// (`smp.cpus`, `limit.cpu_max`), each idle until [`schedule_all`]. Says
/// on serial what it decided; a no-op that says so on one CPU.
pub fn start_all() {
    super::mp::init();
}

/// Let the started CPUs take tasks (the boot CPU, once the scheduler runs).
/// Only a kernel with the entry lock (`LAZYOS_SMP=1`) does; without it the
/// other CPUs stay idle, and the boot log says why.
pub fn schedule_all() {
    super::mp::start_aps();
}

/// Stop every other CPU for a panic, with a bounded wait; takes no lock and
/// allocates nothing, and does nothing while no other CPU is online.
pub fn stop_others() {
    super::mp::stop_others();
}

/// Send `kind` to CPU `cpu` (an index of `arch::cpu::area`); nothing for an
/// index past the table.
#[inline(always)]
pub fn ipi(cpu: usize, kind: Ipi) {
    let Some(area) = super::percpu::area(cpu) else {
        return;
    };
    match kind {
        Ipi::Preempt => super::lapic::send_fixed(area.apic_id(), super::mp::KICK_VECTOR),
        Ipi::Report => super::lapic::send_nmi(area.apic_id()),
    }
}

/// What a CPU spinning with interrupts off owes the others, once per turn of
/// its loop: serve a TLB flush posted to it, and halt if another CPU is
/// panicking (neither request can land as an interrupt there). Every such
/// spin that waits for another CPU calls it, or a flush sent to it never
/// completes (docs/architecture/smp.md, "TLB shootdown").
#[inline(always)]
pub fn serve_pending() {
    super::mp::serve_pending();
}

/// The other CPUs' half of a TLB flush: invalidate `[va, va + pages *
/// PAGE_SIZE)` (0 and 0: everything) on every other online CPU and wait
/// for each. With one CPU online, nothing is touched.
#[inline(always)]
pub fn flush_others(va: u64, pages: u64) {
    if count() > 1 {
        super::mp::shootdown_others(va, pages);
    }
}

/// The physical page starting a CPU needs for itself, which the memory map
/// must leave to the kernel (x86-64: the real-mode trampoline below 1 MiB);
/// `None` where starting a CPU needs none.
pub const START_PAGE: Option<u64> = Some(super::mp::TRAMPOLINE_PHYS);

#[cfg(lazyos_tests)]
/// Flush requests CPU `cpu` has served since boot (the suite proves a
/// waiter served one from its spin); 0 for an index past the table.
pub fn flushes_served(cpu: usize) -> u64 {
    super::mp::flushes_served(cpu)
}
