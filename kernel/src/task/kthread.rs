//! Ring-0 threads for the in-kernel test suite (test builds only).
//!
//! The suite otherwise drives the scheduler without ever switching tasks
//! (`harness::switch_current`). A kernel thread is a real task: its own slot,
//! kernel stack and saved interrupt frame, entering a Rust function in ring 0
//! on the kernel's address space, so wake, yield and interrupt-return paths
//! can be exercised end to end (docs/performance-plan.md P1).
//!
//! A thread never returns; the test that spawned it parks it on a wait queue
//! it owns, then ends it with `harness::finish` and reaps it as the kernel
//! task (its parent).

use super::*;

/// Spawn a kernel thread in `class` that starts at `entry` with interrupts
/// off (like a syscall body). Returns its slot.
pub fn spawn_kernel_thread(
    name: &'static str,
    entry: extern "C" fn() -> !,
    class: PriorityClass,
) -> Result<usize, &'static str> {
    let mut tasks = TASKS.lock();
    let (index, stack) = kstack::claim_slot(&tasks).map_err(kstack::ClaimError::message)?;
    let top = stack.top();
    // SAFETY: the top of a kernel stack nothing else uses (the slot is
    // free, or the stack was just allocated).
    let base = unsafe { crate::arch::exec::new_kernel_context(top, entry as usize as u64) };
    let pass = virtual_now(&tasks);
    credentials::reset_for_task(index);
    fpu::reset(index);
    signal::thread_born(index, None);
    tasks[index] = Some(Task {
        name,
        kind: Kind::Native,
        // The spawner's space: a thread a test starts inside a user table
        // runs in that table, as the test's own code does.
        aspace: mem::active_space(),
        kstack_top: top,
        kstack: Some(stack),
        frame: base,
        state: TaskState::Runnable,
        class,
        weight: class.default_weight(),
        pass,
        cpu_ticks: 0,
        wake_reason: None,
        clear_child_tid: 0,
        parent: KERNEL_TASK,
        pgid: index,
        sid: index,
        exit_status: 0,
        heap_break: 0,
        tls: 0,
        fds: FdTable::standard(),
        cwd: None,
        linux: LinuxExtras::default(),
        output: Vec::new(),
        input: VecDeque::new(),
        guard: guard::State::new(),
    });
    super::runq::sync(&tasks, index);
    // A CPU with nothing to do may start it now (S8.3c).
    super::kick::place(&tasks, index);
    Ok(index)
}
