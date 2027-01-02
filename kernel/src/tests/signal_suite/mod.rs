//! Signals (issue #60).

use super::*;
use crate::task::signal::{self, Disposition, SigInfo};
use crate::task::{TaskState, WaitKind, WakeReason};

/// Each test starts from one runnable kernel task, an empty task table and
/// an empty signal registry.
pub(in crate::tests) fn fresh() -> Result<(), String> {
    task::register_kernel();
    task::harness::reset();
    task::harness::switch_current(task::KERNEL_TASK);
    signal::harness::reset();
    check!(
        task::harness::state(task::current()) == Some(TaskState::Runnable),
        "kernel task is not runnable after reset: {:?}",
        task::harness::state(task::current())
    );
    Ok(())
}

fn send(target: usize, sig: u8) -> Result<(), String> {
    let me = task::current();
    signal::send_to_slot(me, target, sig, SigInfo::user(me, signal::SI_USER))
        .map_err(|error| format!("send {sig} to {target}: {error:?}"))
}

mod delivery;
mod dethread;
mod dethread_live;
mod group_end;
mod hardening;
mod jobs;
mod jobs_sleep;
mod kill_parked;
mod killwatch;
mod linux_abi;
mod native_kill;
mod queued;
mod queued_threads;
mod rtmax;
mod suspend;
pub(in crate::tests) mod sweep_space;
mod wait_interrupt;

pub(super) use delivery::*;
pub(super) use dethread::*;
pub(super) use dethread_live::*;
pub(super) use group_end::*;
pub(super) use hardening::*;
pub(super) use kill_parked::*;
pub(super) use killwatch::*;
pub(super) use linux_abi::*;
pub(super) use native_kill::*;
pub(super) use rtmax::*;
pub(super) use suspend::*;
pub(super) use sweep_space::*;
pub(super) use wait_interrupt::*;
// The FP image cases are the backend's (`tests/x86_64`), run here in order.
#[cfg(target_arch = "x86_64")]
pub(super) use super::x86::signal_flags::*;
#[cfg(target_arch = "x86_64")]
pub(super) use super::x86::signal_fpstate::*;
#[cfg(target_arch = "x86_64")]
pub(super) use super::x86::signal_frame::sweep_fpstate_follows_task;
#[cfg(target_arch = "x86_64")]
pub(super) use super::x86::signal_xstate::*;

pub(super) const CASES: &[(&str, Test)] = &[
    #[cfg(target_arch = "x86_64")]
    ("task_signal_fpstate_roundtrip", fpstate_frame_roundtrip),
    #[cfg(target_arch = "x86_64")]
    ("task_signal_fpstate_null_resets", fpstate_null_resets),
    #[cfg(target_arch = "x86_64")]
    ("task_signal_fpstate_forged", fpstate_forged_images),
    #[cfg(target_arch = "x86_64")]
    (
        "task_signal_fpstate_other_slot",
        fpstate_other_slot_uses_saved_area,
    ),
    #[cfg(target_arch = "x86_64")]
    ("task_signal_fpstate_soak", fpstate_soak),
    #[cfg(target_arch = "x86_64")]
    ("task_signal_xstate_frame_layout", xstate_frame_layout),
    #[cfg(target_arch = "x86_64")]
    (
        "task_signal_xstate_roundtrip_edit",
        xstate_roundtrip_and_edit,
    ),
    #[cfg(target_arch = "x86_64")]
    ("task_signal_xstate_forged_areas", xstate_forged_areas),
    #[cfg(target_arch = "x86_64")]
    ("task_signal_xstate_fxsave_frame", xstate_fxsave_frame),
    #[cfg(target_arch = "x86_64")]
    ("task_signal_xstate_soak", xstate_soak),
    #[cfg(target_arch = "x86_64")]
    (
        "task_signal_fpstate_sweep_follows_task",
        sweep_fpstate_follows_task,
    ),
    ("task_signal_block_unblock", block_unblock_pending),
    ("task_signal_kill_wakes_sleeper", kill_wakes_blocked),
    ("task_signal_kill_uncatchable", sigkill_uncatchable),
    (
        "task_signal_kill_defers_tasks_parked_in_kernel",
        kill_defers_tasks_parked_in_kernel,
    ),
    ("task_signal_soak_kill_parked", soak_kill_parked),
    (
        "task_signal_exit_group_spares_threads_in_kernel",
        exit_group_spares_threads_inside_the_kernel,
    ),
    (
        "task_signal_fault_spares_threads_in_kernel",
        fault_spares_threads_inside_the_kernel,
    ),
    (
        "task_signal_group_end_finishes_user_threads",
        group_end_finishes_user_threads_at_once,
    ),
    ("task_signal_group_end_soak", group_end_soak),
    (
        "task_signal_stop_reaches_the_native_boundary",
        stop_reaches_the_native_boundary,
    ),
    ("task_signal_stray_wakes_and_init", stray_wakes_and_init),
    (
        "task_signal_stop_spares_threads_in_kernel",
        stop_leaves_threads_inside_the_kernel_alone,
    ),
    (
        "task_signal_fatal_pending_follows_kill",
        fatal_pending_follows_the_kill,
    ),
    (
        "task_signal_kill_slow_names_stuck_thread",
        kill_slow_line_names_the_stuck_thread,
    ),
    (
        "task_signal_kill_slow_zombie_budget_exec",
        kill_slow_zombie_budget_and_exec,
    ),
    ("task_signal_soak_kill_every_state", soak_kill_every_state),
    ("task_signal_sigchld_child_exit", sigchld_on_child_exit),
    (
        "task_signal_handler_frame_roundtrip",
        handler_frame_roundtrip,
    ),
    ("task_signal_sigset_numbering", sigset_numbering),
    (
        "task_signal_linux_sigprocmask_boundary",
        linux_sigprocmask_sigset_boundary,
    ),
    ("task_signal_linux_sigset_soak", linux_sigset_soak),
    (
        "task_signal_rtmax_sent_blocked_and_pending",
        rtmax_sent_blocked_and_pending,
    ),
    ("task_signal_number_range", signal_number_range),
    ("task_signal_rtmax_runs_its_handler", rtmax_runs_its_handler),
    ("task_signal_rtmax_default_ends", rtmax_default_ends),
    ("task_signal_rtmax_ends_a_suspend", rtmax_ends_a_suspend),
    ("task_signal_soak_every_signal", soak_every_signal),
    ("task_signal_stop_continue", stop_continue),
    (
        "task_signal_sigreturn_frame_is_sanitised",
        sigreturn_frame_is_sanitised,
    ),
    #[cfg(target_arch = "x86_64")]
    (
        "task_signal_sigreturn_flags_are_sanitised",
        sigreturn_flags_are_sanitised,
    ),
    #[cfg(target_arch = "x86_64")]
    ("task_signal_sanitize_flags_soak", sanitize_flags_soak),
    (
        "task_signal_frame_arithmetic_is_checked",
        frame_arithmetic_is_checked,
    ),
    ("task_signal_soak_frame_validation", soak_frame_validation),
    (
        "task_signal_kill_needs_uid_or_capability",
        kill_needs_matching_uid_or_capability,
    ),
    ("task_signal_sigcont_within_session", sigcont_within_session),
    (
        "task_signal_kill_all_spares_init",
        kill_all_spares_init_and_respects_permissions,
    ),
    ("task_signal_soak_kill_permissions", soak_kill_permissions),
    ("task_signal_native_kill_syscall", native_kill_syscall_rules),
    ("task_signal_soak_native_kill", soak_native_kill),
    (
        "task_signal_native_sigterm_fatal_at_syscall_return",
        native_sigterm_fatal_at_syscall_return,
    ),
    ("task_signal_soak_native_sigterm", soak_native_sigterm),
    (
        "task_signal_suspend_swaps_and_restores_the_mask",
        suspend_swaps_and_restores_the_mask,
    ),
    (
        "task_signal_suspend_ignored_signals_and_owner",
        suspend_ignores_ignored_signals_and_is_per_task,
    ),
    ("task_signal_soak_suspend_cycles", soak_suspend_cycles),
    (
        "task_signal_sweep_frame_in_target_space",
        sweep_frame_in_target_space,
    ),
    (
        "task_signal_soak_sweep_space_isolation",
        soak_sweep_space_isolation,
    ),
    (
        "task_signal_wait_interrupted_by_linux_signals",
        wait_interrupted_by_linux_signals,
    ),
    ("task_signal_soak_wait_interrupted", soak_wait_interrupted),
    (
        "task_signal_exec_ends_the_other_threads",
        exec_ends_the_other_threads,
    ),
    (
        "task_signal_exec_from_a_thread_keeps_the_pid",
        exec_from_a_thread_keeps_the_pid,
    ),
    (
        "task_signal_exec_refused_while_dying",
        exec_refused_while_dying,
    ),
    (
        "task_signal_exec_wakes_siblings_parked_elsewhere",
        exec_wakes_siblings_parked_elsewhere,
    ),
    (
        "task_signal_exec_waits_for_unwinding_threads",
        exec_waits_for_unwinding_threads,
    ),
    (
        "task_signal_exec_loses_to_a_kill_while_waiting",
        exec_loses_to_a_kill_while_waiting,
    ),
    ("task_signal_soak_exec_dethread", soak_exec_dethread),
    ("task_signal_queued_in_order", queued::wait_in_order),
    ("task_signal_queued_of_a_thread", queued::of_a_thread),
    ("task_signal_queued_limit", queued::limit),
    ("task_signal_queued_ignored", queued::ignored),
    ("task_signal_queued_calls", queued::calls),
    ("task_signal_queued_to_another", queued::to_another),
    ("task_signal_queued_waits", queued::waits),
    ("task_signal_queued_service", queued::service),
    (
        "task_signal_queued_wakes_one_waiter_each",
        queued_threads::wake_one_waiter_each,
    ),
    (
        "task_signal_queued_keep_what_was_handed",
        queued_threads::keep_what_was_handed,
    ),
    (
        "task_signal_queued_not_to_the_dying",
        queued_threads::not_to_the_dying,
    ),
    (
        "task_signal_queued_kernel_and_kill",
        queued_threads::kernel_and_kill,
    ),
    (
        "task_signal_queued_quiet_continue",
        queued_threads::quiet_continue,
    ),
    (
        "task_signal_queued_stop_drops_continue",
        queued_threads::stop_drops_continue,
    ),
    (
        "task_signal_queued_leader_number",
        queued_threads::leader_number,
    ),
    (
        "task_signal_queued_across_exec",
        queued_threads::across_exec,
    ),
    ("task_signal_queued_soak", queued::soak),
    ("task_signal_jobs_told_once", jobs::told_once),
    ("task_signal_jobs_told_of_an_end", jobs::told_of_an_end),
    ("task_signal_jobs_unwanted_signal", jobs::unwanted_signal),
    (
        "task_signal_jobs_with_its_last_thread",
        jobs::with_its_last_thread,
    ),
    (
        "task_signal_jobs_not_while_it_dies",
        jobs::not_while_it_dies,
    ),
    (
        "task_signal_jobs_killed_before_it_stops",
        jobs::killed_before_it_stops,
    ),
    (
        "task_signal_jobs_killed_while_it_stops",
        jobs::killed_while_it_stops,
    ),
    (
        "task_signal_jobs_told_by_the_next_tick",
        jobs::told_by_the_next_tick,
    ),
    ("task_signal_jobs_refusals", jobs::refusals),
    ("task_signal_jobs_sleeps_go_on", jobs_sleep::sleeps_go_on),
    ("task_signal_jobs_service", jobs::service),
    ("task_signal_jobs_soak", jobs::soak),
];
