//! The scheduler's delivery boundary: default actions and handler frames for
//! tasks whose saved frame is a user frame.
//!
//! A handler frame is a write to the task's user stack, and the kernel writes
//! user memory through whatever page table is installed. The timer sweep runs
//! with the table of the task the tick interrupted, so it may only lay out a
//! frame for a task that shares that table; for any other task the frame
//! would land in the interrupted task's copy of the address (or nowhere), and
//! the target would resume at its handler with a stack holding no frame and
//! `ret` into garbage (issue #375: BusyBox `sh` dying with `rip 0x2` when a
//! child's exit posted `SIGCHLD` while the shell sat preempted). Such a task
//! is left pending and delivered by [`deliver_on_resume`], which the scheduler
//! calls once the task's own table is installed: its return to user mode,
//! exactly where Linux delivers.

use super::*;
use crate::mem::AddressSpace;
use crate::mem::PAGE_SIZE;
use crate::task::trace;

/// One task the timer sweep ended, to be finished with its side effects after
/// the task table lock is dropped.
#[derive(Clone, Copy)]
pub struct SweepFinish {
    /// The task that was ended (its process dies with it on a fatal signal).
    pub slot: u16,
    /// Its parent, to receive `SIGCHLD` once the table lock is dropped.
    pub parent: u16,
    /// The exit status recorded, truncated (diagnostics). The fields are
    /// narrow on purpose: the sweep returns one of these per task slot by
    /// value in timer-interrupt context, where a kernel stack is scarce.
    #[allow(dead_code)]
    pub status: u32,
}

const _: () = assert!(MAX_TASKS <= u16::MAX as usize);

/// Terminations one [`sweep`] reports. The list is returned by value in
/// timer-interrupt context, where a kernel stack is scarce, so it holds a
/// fixed batch (1 KiB), not one entry per task slot (8 KiB at 1024): a sweep
/// that fills it stops, and the tasks it did not reach still have their
/// signal pending for the next scheduler entry.
pub const SWEEP_BATCH: usize = 128;

const NO_FINISH: SweepFinish = SweepFinish {
    slot: 0,
    parent: 0,
    status: 0,
};

/// Apply default actions to every runnable task whose saved frame is a user
/// frame, and handler frames to those whose table is `active_aspace` (the one
/// installed right now). Runs on the scheduler's lock, so it mutates the task
/// table in place and returns the terminations (with their length) for
/// post-processing after the lock is dropped.
///
/// Only runnable threads with a deliverable signal are visited (P6.1): one
/// pass over the signal tables finds them, and nothing else runs when there
/// are none, which is nearly every entry. A thread's deliverable signals are
/// its own pending set and its process's shared one, less what it blocks.
///
/// # Safety
/// `tasks` must be the live task table; each `Task::frame` must point at an
/// interrupt frame (the scheduler stores exactly that).
pub unsafe fn sweep(
    tasks: &mut [Option<Task>; MAX_TASKS],
    active_aspace: AddressSpace,
) -> ([SweepFinish; SWEEP_BATCH], usize) {
    let mut finished = [NO_FINISH; SWEEP_BATCH];
    let mut finished_len = 0;
    let ready = deliverable_slots(tasks);
    for slot in ready.iter() {
        if finished_len == SWEEP_BATCH {
            break;
        }
        if let Some(finish) = sweep_slot(tasks, slot, active_aspace) {
            finished[finished_len] = finish;
            finished_len += 1;
        }
    }
    (finished, finished_len)
}

/// The runnable threads with a signal their mask lets through, collected
/// without allocating (scheduler context) or creating registry entries.
fn deliverable_slots(tasks: &[Option<Task>; MAX_TASKS]) -> SlotList {
    let mut ready = SlotList::new();
    let runnable = crate::task::runq::runnable_any();
    peek(|procs, threads| {
        // Nearly always nothing is waiting in any process's shared set, and
        // the scan below then only reads each runnable thread's own.
        let any_shared = procs.iter().any(|state| state.pending != 0);
        for slot in runnable.iter() {
            let Some(task) = tasks[slot].as_ref().filter(|_| slot != KERNEL_TASK) else {
                continue;
            };
            let mut pending = threads[slot].pending;
            if any_shared {
                if let Some(state) = procs.iter().find(|state| state.aspace == task.aspace) {
                    pending |= state.pending;
                }
            }
            if pending & !clean_mask(threads[slot].blocked) != 0 {
                ready.push(slot);
            }
        }
    });
    ready
}

/// Whether thread `slot` of process `aspace` has a signal its mask lets through
/// (a lookup: it never creates the registry entry `with_signals` would).
pub(super) fn has_deliverable(aspace: AddressSpace, slot: usize) -> bool {
    peek(|procs, threads| {
        let thread = &threads[slot];
        let shared = procs
            .iter()
            .find(|state| state.aspace == aspace)
            .map_or(0, |state| state.pending);
        (thread.pending | shared) & !clean_mask(thread.blocked) != 0
    })
}

/// Whether a wait that `slot` was woken from with `Interrupted` must end and
/// return to the syscall boundary rather than park again: its process is
/// being killed, a native task has a default-fatal signal pending, or a Linux
/// task has any signal its mask lets through (delivered, or acted on, at the
/// syscall return, as Linux interrupts a blocking call). Without it a task
/// parked in a long wait (an idle desktop client, P7) keeps a `SIGTERM`, and
/// even the `SIGKILL` that follows it, waiting until its own deadline.
pub fn wait_interrupted(slot: usize) -> bool {
    if super::killed(slot) || super::native_fatal_pending(slot).is_some() {
        return true;
    }
    let Some((aspace, kind)) = super::slot_info(slot) else {
        return false;
    };
    kind == super::Kind::Linux && has_deliverable(aspace, slot)
}

/// Whether the awake task `slot` must not go to sleep in an interruptible wait:
/// a signal came that nothing woke it for. Unlike [`wait_interrupted`], which
/// explains a wake, this sees signals that wake nobody because they are
/// ignored (a child's end), and passes over them.
pub fn wait_forestalled(slot: usize) -> bool {
    if super::killed(slot) || super::native_fatal_pending(slot).is_some() {
        return true;
    }
    let Some((aspace, super::Kind::Linux)) = super::slot_info(slot) else {
        return false;
    };
    peek(|procs, threads| {
        let Some(state) = procs.iter().find(|state| state.aspace == aspace) else {
            return false;
        };
        let thread = &threads[slot];
        let ready = (thread.pending | state.pending) & !clean_mask(thread.blocked);
        (1..super::NSIG as u8)
            .filter(|&sig| ready & super::bit(sig) != 0)
            .any(|sig| !state.actions[sig as usize].ignores(sig))
    })
}

/// Deliver to the task the scheduler is about to resume, whose address space
/// is installed. Returns the termination when delivery ended the task (a
/// frame that cannot be built), which the caller must honour by picking
/// another task: a finished task is never resumed into user mode.
pub fn deliver_on_resume(slot: usize) -> Option<SweepFinish> {
    if slot == KERNEL_TASK {
        return None;
    }
    let active = crate::mem::active_space();
    let mut tasks = TASKS.lock();
    // Nearly every switch: nothing pending, so skip the frame inspection.
    let aspace = tasks[slot].as_ref()?.aspace;
    if !has_deliverable(aspace, slot) {
        with_thread(slot, |thread| thread.frame_deferred_at = 0);
        return None;
    }
    // SAFETY: `tasks` is the live table and the scheduler stores an interrupt
    // frame in every `Task::frame`.
    unsafe { sweep_slot(&mut tasks, slot, active) }
}

/// Apply the next actionable signal of one runnable task with a user frame,
/// consuming ignored ones on the way. Handler frames are written only when
/// the task's table is `active_aspace`; otherwise the signal stays pending for
/// [`deliver_on_resume`]. Returns the termination if the task was ended.
///
/// # Safety
/// As [`sweep`].
unsafe fn sweep_slot(
    tasks: &mut [Option<Task>; MAX_TASKS],
    slot: usize,
    active_aspace: AddressSpace,
) -> Option<SweepFinish> {
    // Running on another CPU (S8.3c): its saved frame is stale and its
    // state is that CPU's to change. Its own CPU's next scheduler entry (a
    // tick at most) delivers.
    if crate::task::oncpu::elsewhere(slot) {
        return None;
    }
    let (aspace, kind, rsp) = {
        let task = tasks[slot].as_ref()?;
        if task.state != TaskState::Runnable {
            return None;
        }
        (task.aspace, task.kind, task.frame)
    };
    // Only a frame saved from ring 3 can take a user handler; a task parked
    // inside the kernel (woken wait) is delivered by its syscall return.
    // SAFETY: `rsp` is the `Task::frame` of a slot not running elsewhere, read under the table.
    if !unsafe { saved_frame(rsp) }.user_mode() {
        return None;
    }
    while let Some((sig, disposition)) = next_deliverable(aspace, slot) {
        match disposition {
            Disposition::Ignore => clear_pending(aspace, slot, sig),
            Disposition::Default => match default_action(sig) {
                DefaultAction::Ignore | DefaultAction::Cont => clear_pending(aspace, slot, sig),
                DefaultAction::Stop => {
                    // INVARIANT: `tasks[slot]` was `Some` above and `tasks`
                    // is held exclusively for the whole call, so the slot is
                    // still occupied here. Same single-CPU caveat as the
                    // scheduler unwraps in `task/mod.rs`.
                    #[allow(clippy::unwrap_used)]
                    let task = tasks[slot].as_mut().unwrap();
                    task.state = TaskState::Blocked {
                        wait: WaitKind::Signal,
                        deadline: None,
                    };
                    task.wake_reason = None;
                    crate::task::runq::sync(tasks, slot);
                    return None;
                }
                DefaultAction::Term | DefaultAction::Core => {
                    return finish(tasks, slot, fatal_status(aspace, sig));
                }
            },
            Disposition::Handler { flags, .. } => {
                if aspace != active_aspace {
                    return None;
                }
                // SAFETY: `rsp` is the saved frame `sweep_slot` was given.
                if unsafe { frame_waits_for_file(aspace, slot, kind, rsp, flags) } {
                    // This runs in the timer interrupt: reading the file page
                    // would take the filesystem's lock, whose holder cannot run
                    // while we spin, and park inside an interrupt (audit H13).
                    // The signal stays pending and is delivered on the task's
                    // next syscall return, in task context, where the fault can
                    // park. A task that never makes a syscall waits a bounded
                    // time, then takes the `SIGSEGV` of a frame that cannot be
                    // laid out.
                    let now = crate::task::ticks().max(1);
                    let since = with_thread(slot, |thread| {
                        if thread.frame_deferred_at == 0 {
                            thread.frame_deferred_at = now;
                        }
                        thread.frame_deferred_at
                    });
                    if now - since <= FRAME_DEFER_LIMIT {
                        return None;
                    }
                    return finish(tasks, slot, 128 + SIGSEGV as u64);
                }
                with_thread(slot, |thread| thread.frame_deferred_at = 0);
                return enter_handler(tasks, slot, aspace, kind, rsp, sig);
            }
        }
    }
    // Nothing is waiting any more: a later deferral starts its clock afresh.
    with_thread(slot, |thread| thread.frame_deferred_at = 0);
    None
}

/// How many ticks (100 Hz: three seconds) a handler may wait for a frame that
/// needs a file page read in before the thread takes `SIGSEGV`.
pub const FRAME_DEFER_LIMIT: u64 = 300;

/// Whether laying out the handler frame for `slot` (whose saved frame is
/// `rsp`) would fault in a page of a file mapping. The frame is written
/// through the installed table by the sweep, which runs in the timer
/// interrupt with the task table locked: a page of an anonymous mapping can
/// be materialised there (a frame allocation, nothing that parks), a file page
/// cannot (`mem::filemap::fault` reads the file, under a lock the interrupted
/// task may hold, and may park).
///
/// A stack that cannot hold a frame at all (the build fails before writing)
/// needs no read.
///
/// # Safety
/// As [`sweep`]: `rsp` is an interrupt frame saved by the scheduler.
unsafe fn frame_waits_for_file(
    aspace: AddressSpace,
    slot: usize,
    kind: Kind,
    rsp: u64,
    flags: u64,
) -> bool {
    // SAFETY: `rsp` is the `Task::frame` of a slot not running elsewhere, read under the table.
    let regs = unsafe { saved_frame(rsp) }.user_context();
    let (altstack, on_altstack) = with_thread(slot, |thread| (thread.altstack, thread.on_altstack));
    let top = if flags & SA_ONSTACK != 0 && altstack.enabled && !on_altstack {
        harden::altstack_top(altstack.sp, altstack.size)
    } else {
        Some(regs.sp())
    };
    let Some(top) = top else {
        return false;
    };
    let low = if kind == Kind::Linux {
        frame_base(top)
    } else {
        native_frame_base(top)
    };
    let Some(low) = low else {
        return false;
    };
    let mut page = crate::mem::layout::page_down(low);
    while page < top {
        if crate::mem::resident_pages(aspace, page, page + PAGE_SIZE) == 0
            && crate::mem::vma::find(aspace, page).is_some_and(|vma| vma.kind.is_file_mapping())
        {
            return true;
        }
        page += PAGE_SIZE;
    }
    false
}

/// Rewrite `slot`'s saved frame so it resumes in the handler for `sig`, with
/// the signal frame laid out on its user stack (through the installed table,
/// which the caller guarantees is the task's own).
///
/// # Safety
/// As [`sweep`].
unsafe fn enter_handler(
    tasks: &mut [Option<Task>; MAX_TASKS],
    slot: usize,
    aspace: AddressSpace,
    kind: Kind,
    rsp: u64,
    sig: u8,
) -> Option<SweepFinish> {
    let armed = arm_handler(aspace, slot, sig)?;
    // SAFETY: `rsp` is the `Task::frame` of a slot not running elsewhere, read under the table.
    let frame = unsafe { saved_frame(rsp) };
    let mut regs = frame.user_context();
    let Some(result) = prepare_handler(&regs, sig, &armed, kind != Kind::Linux, slot) else {
        // No frame can be built: end the task like an unhandled `SIGSEGV`.
        return finish(tasks, slot, 128 + SIGSEGV as u64);
    };
    trace::record_signal(slot, sig, trace::Via::TimerSweep, regs.pc(), regs.sp());
    let siginfo = kind == Kind::Linux && armed.flags & SA_SIGINFO != 0;
    let rest = siginfo.then_some((result.info, result.ucontext));
    regs.enter_handler(result.pc, result.sp, result.ret, sig as u64, rest);
    frame.set_user_context(&regs);
    None
}

/// End `slot` under the table lock, recording the finish for the caller.
fn finish(tasks: &mut [Option<Task>; MAX_TASKS], slot: usize, status: u64) -> Option<SweepFinish> {
    let aspace = tasks[slot].as_ref().map(|task| task.aspace);
    if let Some(sig) = aspace.and_then(|aspace| term_signal_of(aspace, status)) {
        crate::task::linuxstate::note_term_signal(tasks, slot, sig);
    }
    process::finish_locked(tasks, slot, status).map(|parent| SweepFinish {
        slot: slot as u16,
        parent: parent as u16,
        status: status as u32,
    })
}

/// Finish a sweep's terminations: repaint, wake `wait4`, and post `SIGCHLD`.
/// Must be called with the task table lock released.
pub fn finish_sweep(finished: &[SweepFinish]) {
    if finished.is_empty() {
        return;
    }
    NEEDS_REDRAW.store(true, core::sync::atomic::Ordering::Relaxed);
    crate::task::family::deliver_parent_death();
    for done in finished {
        // A fatal signal ends the whole thread group, not the one thread the
        // sweep happened to catch (Linux's group exit): the rest follow it.
        // Not a thread that another thread's `execve` ended: that one goes
        // alone.
        if let Some((aspace, _)) = slot_info(done.slot as usize) {
            if term_signal_of(aspace, u64::from(done.status)).is_some()
                && !exec_victim(aspace, done.slot as usize)
            {
                kill_process(aspace, u64::from(done.status));
            }
        }
        let parent = done.parent as usize;
        if parent != KERNEL_TASK && parent != 0 {
            crate::task::family::count_notification(parent);
            post_sigchld(parent);
            crate::task::childbell::ring(parent);
        }
    }
    crate::task::wait::CHILD_EXIT.notify_all();
}
