//! The contract every `arch` backend must meet (`docs/arch-abstraction-plan.md`,
//! section 4): one file per seam, each with its correctness cases and a soak.
//! The cases call only the seams; the one backend dependency is the trap
//! round trip's ring-3 program, which is machine code (`tests::x86`), and
//! the PC's ECAM comparison, run from this table (`tests::x86::pci_ecam`).

mod abi;
mod aspace;
mod aspace_map;
mod bus;
mod caps;
mod cpu;
mod flush;
mod intc;
mod irq;
mod layout;
mod power;
#[cfg(target_arch = "x86_64")]
pub(super) mod round_trip;
mod smp;
mod time;
mod timer;
mod trap;

use super::*;

/// S13's cases and S6's flush, run after the bring-up (`tests::suite`):
/// with `-smp N` the other CPUs are online by then.
pub(super) const SMP_CASES: &[(&str, Test)] = &[
    ("arch_smp_count_matches_online", smp::count_matches_online),
    ("arch_smp_soak", smp::soak),
    (
        "arch_flush_targets_name_every_other_cpu",
        flush::targets_name_every_other_cpu,
    ),
    (
        "arch_flush_here_drops_this_cpus_entry",
        flush::here_drops_this_cpus_entry,
    ),
    (
        "arch_flush_others_drop_their_entries",
        flush::others_drop_their_entries,
    ),
    ("arch_flush_soak", flush::soak),
];

pub(super) const CASES: &[(&str, Test)] = &[
    ("arch_irq_save_restore_nests", irq::save_restore_nests),
    ("arch_irq_without_restores", irq::without_restores),
    ("arch_irq_wait_returns_enabled", irq::wait_returns_enabled),
    ("arch_irq_in_interrupt_context", irq::in_interrupt_context),
    ("arch_irq_soak", irq::soak),
    ("arch_time_cycles_never_go_back", time::cycles_never_go_back),
    (
        "arch_time_cycles_agree_with_ticks",
        time::cycles_agree_with_ticks,
    ),
    ("arch_time_monotonic_soak", time::monotonic_soak),
    ("arch_timer_hold_stops_the_tick", timer::hold_stops_the_tick),
    (
        "arch_timer_disarm_keeps_the_tick",
        timer::disarm_keeps_the_tick,
    ),
    ("arch_timer_soak", timer::soak),
    ("arch_intc_mask_round_trips", intc::mask_round_trips),
    ("arch_intc_out_of_range", intc::out_of_range),
    ("arch_intc_msi_message", intc::msi_message),
    ("arch_intc_soak", intc::soak),
    ("arch_bus_identity_reads_back", bus::identity_reads_back),
    (
        "arch_bus_write_past_space_is_dropped",
        bus::write_past_space_is_dropped,
    ),
    ("arch_bus_extended_space", bus::extended_space),
    ("arch_bus_soak", bus::soak),
    (
        "arch_power_plan_describes_itself",
        power::plan_describes_itself,
    ),
    ("arch_power_soak", power::soak),
    // The PC's ECAM against its mechanism 1 (backend mechanisms, `tests::x86`).
    #[cfg(target_arch = "x86_64")]
    (
        "pci_ecam_matches_mechanism_1",
        super::x86::pci_ecam::ecam_matches_mechanism_1,
    ),
    #[cfg(target_arch = "x86_64")]
    ("pci_ecam_soak", super::x86::pci_ecam::ecam_soak),
    ("arch_cpu_local_is_area_of_id", cpu::local_is_area_of_id),
    ("arch_cpu_hw_random", cpu::hw_random),
    (
        "arch_layout_windows_are_ordered",
        layout::windows_are_ordered,
    ),
    ("arch_layout_page_helpers", layout::page_helpers),
    ("arch_layout_user_range_edges", layout::user_range_edges),
    ("arch_layout_user_addr_steps", layout::user_addr_steps),
    (
        "arch_layout_validator_refuses_outside",
        layout::validator_refuses_outside,
    ),
    (
        "arch_layout_phys_view_round_trip",
        layout::phys_view_round_trip,
    ),
    ("arch_layout_phys_view_soak", layout::phys_view_soak),
    ("arch_aspace_handle_parts", aspace::handle_parts),
    (
        "arch_aspace_generations_differ_on_reuse",
        aspace::generations_differ_on_reuse,
    ),
    (
        "arch_aspace_switch_publishes_the_handle",
        aspace::switch_publishes_the_handle,
    ),
    ("arch_aspace_registry_soak", aspace::registry_soak),
    ("arch_aspace_fork_soak", aspace::fork_soak),
    (
        "arch_aspace_map_query_protect_unmap",
        aspace_map::map_query_protect_unmap,
    ),
    (
        "arch_aspace_every_leaf_round_trips",
        aspace_map::every_leaf_round_trips,
    ),
    ("arch_aspace_fork_shares_cow", aspace_map::fork_shares_cow),
    (
        "arch_aspace_fork_failure_leaks_nothing",
        aspace_map::fork_failure_leaks_nothing,
    ),
    ("arch_aspace_map_soak", aspace_map::map_soak),
    (
        "arch_trap_context_round_trips_through_a_frame",
        trap::context_round_trips_through_a_frame,
    ),
    (
        "arch_trap_thread_and_kernel_contexts",
        trap::thread_and_kernel_contexts,
    ),
    (
        "arch_trap_restart_rewinds_the_call",
        trap::restart_rewinds_the_call,
    ),
    (
        "arch_trap_syscall_context_reads_the_stack_it_names",
        trap::syscall_context_reads_the_stack_it_names,
    ),
    ("arch_trap_syscall_context_soak", trap::syscall_context_soak),
    #[cfg(target_arch = "x86_64")]
    (
        "arch_trap_frames_round_trip_through_syscall_and_signal",
        round_trip::frames_round_trip_through_syscall_and_signal,
    ),
    #[cfg(target_arch = "x86_64")]
    ("arch_trap_soak", round_trip::soak),
    ("arch_abi_frame_round_trips", abi::frame_round_trips),
    (
        "arch_abi_restartable_calls_are_named",
        abi::restartable_calls_are_named,
    ),
    (
        "arch_abi_image_checks_the_machine",
        abi::image_checks_the_machine,
    ),
    ("arch_abi_soak", abi::soak),
    (
        "arch_abi_native_frame_round_trips",
        abi::native_frame_round_trips,
    ),
    ("arch_abi_native_soak", abi::native_soak),
    ("arch_caps_aliased_mappings", caps::aliased_mappings),
    (
        "arch_caps_aliased_mappings_soak",
        caps::aliased_mappings_soak,
    ),
    ("arch_caps_host_threads", caps::host_threads),
];

/// The tick's hook into the suite (`task::harness::note_tick_locks`, the
/// boot CPU's timer interrupt): runs the interrupt-context probe when armed.
pub fn on_tick() {
    irq::probe();
}

/// Run `body` with interrupts on and the tick released, then hold it again
/// if it was held and put `IF=0` back. The suite otherwise runs with interrupts off.
/// Only the kernel task exists, so a tick has nothing to switch to.
fn with_tick<T>(body: impl FnOnce() -> T) -> T {
    crate::task::register_kernel();
    crate::task::harness::reset();
    crate::task::harness::switch_current(crate::task::KERNEL_TASK);
    crate::task::set_blocked(false);
    let held = crate::arch::timer::tick_held();
    crate::arch::timer::set_tick_held(false);
    crate::arch::irq::enable();
    let result = body();
    crate::arch::irq::disable();
    crate::arch::timer::set_tick_held(held);
    result
}

/// Spin with interrupts on until `ticks` more timer ticks have passed, or a
/// generous bound of loop turns; whether the ticks came.
fn wait_ticks(ticks: u64) -> bool {
    let start = crate::task::ticks();
    for _ in 0..2_000_000_000u64 {
        if crate::task::ticks().wrapping_sub(start) >= ticks {
            return true;
        }
        crate::tests::suite::spin_for_interrupt();
    }
    false
}
