//! Nanosecond deadlines and the timer queue (docs/performance-plan.md, P2).
//!
//! `queue` checks the indexed min-heap on its own (ordering, cancellation,
//! equal deadlines, past and far deadlines, a seeded soak against a model);
//! `live` checks the wiring: tick deadlines keep their 10 ms meaning, ns
//! deadlines expire exactly, real sleeps from 100 µs to 1 s land on time
//! through the deadline timer, and a soak of real kernel threads arming and
//! cancelling timers leaves nothing behind.

use super::*;

pub(in crate::tests) mod live;
mod queue;
pub(in crate::tests) mod soak;

pub(super) const CASES: &[(&str, Test)] = &[
    ("deadline_queue_order", queue::order),
    ("deadline_queue_cancel", queue::cancel),
    ("deadline_queue_same_deadline", queue::same_deadline),
    ("deadline_queue_past_and_wrap", queue::past_and_wrap),
    ("deadline_queue_soak", queue::soak),
    ("deadline_tick_conversion", live::tick_conversion),
    ("deadline_ns_expiry_exact", live::ns_expiry_exact),
    ("deadline_wake_cancels_timer", live::wake_cancels_timer),
    ("deadline_past_returns_at_once", live::past_returns_at_once),
    ("deadline_native_syscall", live::native_syscall),
    ("deadline_realtime_conversion", live::realtime_conversion),
    #[cfg(target_arch = "x86_64")]
    (
        "deadline_event_timer_boot",
        x86::apic_tick::event_timer_boot,
    ),
    ("deadline_tick_abi_10ms", live::tick_abi_10ms),
    ("deadline_sleep_judge_rules", live::sleep_judge_rules),
    ("deadline_sleep_accuracy", live::sleep_accuracy),
    ("deadline_thread_soak", soak::thread_soak),
    // The APIC tick that serves deadlines: the PC's mechanism
    // (`tests::x86::apic_tick`), run here in the suite's order.
    #[cfg(target_arch = "x86_64")]
    ("deadline_apic_tick_rules", x86::apic_tick::rules),
    #[cfg(target_arch = "x86_64")]
    (
        "deadline_apic_tick_rearm_races",
        x86::apic_tick::rearm_races,
    ),
    #[cfg(target_arch = "x86_64")]
    ("deadline_apic_tick_accuracy", x86::apic_tick::accuracy),
    #[cfg(target_arch = "x86_64")]
    (
        "deadline_apic_tick_many_timers",
        x86::apic_tick::many_timers,
    ),
    #[cfg(target_arch = "x86_64")]
    (
        "deadline_apic_tick_mask_toggle_races",
        x86::apic_tick::mask_toggle_races,
    ),
    #[cfg(target_arch = "x86_64")]
    ("deadline_apic_tick_soak", x86::apic_tick::soak),
];

/// A lone runnable kernel task.
pub(in crate::tests) fn kernel_only() {
    task::register_kernel();
    task::harness::reset();
    task::harness::switch_current(task::KERNEL_TASK);
    task::set_blocked(false);
}

/// Run `body` with interrupts on, every line masked and the tick running.
pub(in crate::tests) fn with_tick<T>(body: impl FnOnce() -> T) -> T {
    super::lines::with_tick(true, body)
}

/// A small deterministic generator for the soaks (xorshift64*).
pub(in crate::tests) struct Rng(pub(in crate::tests) u64);

impl Rng {
    pub(in crate::tests) fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    pub(in crate::tests) fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound.max(1)
    }
}

/// Whether QEMU runs this guest with hardware acceleration: timing bounds
/// are only enforced where virtual time is real time. The CPU's suite reads
/// the hypervisor's signature (`tests::x86::hypervisor`); a CPU without a
/// backend has no guest to judge, so it says no.
#[cfg(target_arch = "x86_64")]
pub(in crate::tests) use super::x86::hypervisor::accelerated;

#[cfg(not(target_arch = "x86_64"))]
pub(in crate::tests) fn accelerated() -> bool {
    false
}
