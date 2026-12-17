//! Task bookkeeping: registration, reaping, fd/futex plumbing, wait
//! queues, and the process tree (fork/reap, groups, sessions, signals
//! delivered through kill_group, and the introspection snapshot).

use super::*;
use crate::task::process::GroupError;

/// Fork from the kernel task until `spawn_fork` refuses, then finish and
/// reap every child. Returns how many children fit.
fn fill_and_drain() -> Result<usize, String> {
    let mut children = alloc::vec::Vec::new();
    loop {
        match task::spawn_fork() {
            Ok(slot) => children.push(slot),
            Err(_) => break,
        }
        check!(
            children.len() < task::MAX_TASKS,
            "spawn_fork handed out more slots than the table has"
        );
    }
    let spawned = children.len();
    for (index, slot) in children.iter().enumerate() {
        task::harness::finish(*slot, index as u64);
    }
    for _ in 0..spawned {
        task::reap_child().ok_or("a finished child is not reapable")?;
    }
    check!(
        task::reap_child().is_none(),
        "reap_child returned a child after the table was drained"
    );
    Ok(spawned)
}

/// Build `depth` nested `spawn_fork` children (`spawn_fork` forks the
/// current task, so the harness points `current()` at each new child) and
/// return their slots from root to leaf. Leaves `current()` at the leaf.
fn fork_chain(depth: usize) -> Result<Vec<usize>, String> {
    task::harness::reset();
    task::harness::switch_current(task::KERNEL_TASK);
    let mut chain = Vec::new();
    for level in 0..depth {
        let slot = task::spawn_fork().map_err(|error| format!("level {level}: {error}"))?;
        chain.push(slot);
        task::harness::switch_current(slot);
    }
    Ok(chain)
}

/// Mark `slots` finished leaf-first (so each death re-parents its children)
/// and reap every one of them as init, then reset the table.
fn finish_and_reap_all(slots: &[usize]) -> Result<(), String> {
    for &slot in slots.iter().rev() {
        task::harness::finish(slot, 0);
    }
    task::harness::switch_current(task::KERNEL_TASK);
    let mut reaped = 0;
    while task::reap_child().is_some() {
        reaped += 1;
    }
    check!(
        reaped == slots.len(),
        "reaped {reaped} of {} finished tasks",
        slots.len()
    );
    task::harness::reset();
    Ok(())
}

mod lifecycle;
mod process_tree;
mod reclaim;
mod slots;
mod stale_group;
mod tick_catchup;
mod wait_queue;
mod yield_clock;

#[cfg(target_arch = "x86_64")]
pub(super) use super::x86::avx_state::*;
#[cfg(target_arch = "x86_64")]
pub(super) use super::x86::direction_flag::*;
#[cfg(target_arch = "x86_64")]
pub(super) use super::x86::fpu_state::*;
pub(super) use lifecycle::*;
pub(super) use process_tree::*;
pub(super) use reclaim::*;
pub(super) use slots::*;
pub(super) use stale_group::*;
pub(super) use tick_catchup::*;
pub(super) use wait_queue::*;
pub(super) use yield_clock::*;

pub(super) const CASES: &[(&str, Test)] = &[
    ("task_kernel_registered", kernel_registered),
    ("task_block_wake_roundtrip", block_wake_roundtrip),
    ("task_fork_reap_churn", fork_reap_churn),
    ("task_thread_exit_reclaim", thread_exit_reclaim),
    ("task_slots_fill_table", slots_fill_table),
    ("task_slots_soak_recycle", slots_soak_recycle),
    ("task_thread_churn_generations", thread_churn_generations),
    (
        "task_soak_thread_exit_generations",
        soak_thread_exit_generations,
    ),
    (
        "task_kstack_lives_and_dies_with_its_task",
        kstack_lives_and_dies_with_its_task,
    ),
    ("task_threads_fill_the_ceiling", threads_fill_the_ceiling),
    (
        "task_threads_stop_before_the_heap_runs_out",
        threads_stop_before_the_heap_runs_out,
    ),
    ("task_thread_ceiling_soak", thread_ceiling_soak),
    ("task_reclaim_wakes_pipe_peer", reclaim_wakes_pipe_peer),
    ("task_reclaim_pipe_close_soak", reclaim_pipe_close_soak),
    ("task_futex_wait_mismatch", futex_wait_mismatch),
    ("task_fd_table", fd_table),
    ("task_wait_queue_block_wake", wait_queue_block_wake),
    (
        "task_wait_queue_deadline_timeout",
        wait_queue_deadline_timeout,
    ),
    (
        "task_wait_queue_notify_all_order",
        wait_queue_notify_all_order,
    ),
    (
        "task_wait_queue_blocked_not_scheduled",
        wait_queue_blocked_not_scheduled,
    ),
    ("task_yield_does_not_tick", yield_does_not_tick),
    ("task_clock_periods_rounding", clock_periods_rounding),
    (
        "task_interrupts_off_spin_keeps_clock",
        interrupts_off_spin_keeps_clock,
    ),
    ("task_interrupts_off_spin_soak", interrupts_off_spin_soak),
    (
        "task_tick_on_parked_task_is_idle",
        tick_on_parked_task_is_idle,
    ),
    #[cfg(target_arch = "x86_64")]
    (
        "task_entry_clears_direction_flag",
        entry_clears_direction_flag,
    ),
    #[cfg(target_arch = "x86_64")]
    ("task_entry_direction_flag_soak", entry_direction_flag_soak),
    #[cfg(target_arch = "x86_64")]
    ("task_fpu_reset_is_default", fpu_reset_is_default),
    #[cfg(target_arch = "x86_64")]
    (
        "task_fpu_switch_keeps_each_tasks_state",
        fpu_switch_keeps_each_tasks_state,
    ),
    #[cfg(target_arch = "x86_64")]
    (
        "task_fpu_inherit_then_exec_reset",
        fpu_inherit_then_exec_reset,
    ),
    #[cfg(target_arch = "x86_64")]
    (
        "task_fpu_real_switch_to_a_user_task",
        fpu_real_switch_to_a_user_task,
    ),
    #[cfg(target_arch = "x86_64")]
    ("task_fpu_switch_soak_all_slots", fpu_switch_soak_all_slots),
    #[cfg(target_arch = "x86_64")]
    ("task_avx_enabled_at_boot", avx_enabled_at_boot),
    #[cfg(target_arch = "x86_64")]
    (
        "task_avx_vex_instructions_execute",
        avx_vex_instructions_execute,
    ),
    #[cfg(target_arch = "x86_64")]
    (
        "task_avx_switch_keeps_each_tasks_ymm",
        avx_switch_keeps_each_tasks_ymm,
    ),
    #[cfg(target_arch = "x86_64")]
    (
        "task_avx_inherit_then_exec_reset",
        avx_inherit_then_exec_reset,
    ),
    #[cfg(target_arch = "x86_64")]
    (
        "task_avx_real_switch_to_a_user_task",
        avx_real_switch_to_a_user_task,
    ),
    #[cfg(target_arch = "x86_64")]
    ("task_avx_switch_soak_all_slots", avx_switch_soak_all_slots),
    #[cfg(target_arch = "x86_64")]
    ("task_avx_fxsave_fallback_path", avx_fxsave_fallback_path),
    #[cfg(target_arch = "x86_64")]
    ("task_avx_switch_cost", avx_switch_cost),
    #[cfg(target_arch = "x86_64")]
    (
        "task_avx_other_slot_and_header_sanitising",
        avx_other_slot_and_header_sanitising,
    ),
    (
        "task_voluntary_park_expires_deadline",
        voluntary_park_expires_deadline,
    ),
    (
        "task_voluntary_entry_sweeps_other_deadlines",
        voluntary_entry_sweeps_other_deadlines,
    ),
    ("task_process_tree_fork", process_tree_fork),
    ("task_pgid_sid_inherit", pgid_sid_inherit),
    ("task_setsid_new_session", setsid_new_session),
    ("task_group_number_not_reused", group_number_is_not_reused),
    (
        "task_setpgid_refuses_stale_group",
        setpgid_refuses_a_stale_group,
    ),
    ("task_stale_group_soak", stale_group_soak),
    (
        "task_stale_group_pinned_slot_stays_free",
        pinned_slot_is_never_the_last_resort,
    ),
    (
        "task_setpgid_back_into_own_group",
        setpgid_back_into_own_group,
    ),
    ("task_reparent_on_death", reparent_on_death),
    ("task_kill_group_terminates", kill_group_terminates),
    ("task_process_list_snapshot", process_list_snapshot),
    (
        "task_snapshot_matches_process_list",
        task_snapshot_matches_process_list,
    ),
    (
        "task_snapshot_soak_fork_churn",
        task_snapshot_soak_fork_churn,
    ),
];
