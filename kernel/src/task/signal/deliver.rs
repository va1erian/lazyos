//! Signal delivery at the syscall boundary: arming handlers, default actions
//! and the frame built on the way out of a Linux syscall. The scheduler-side
//! boundary (the timer sweep and delivery on resume) is `sweep.rs`.

use super::*;
use crate::mem::AddressSpace;
use crate::task::trace;

// ---------------------------------------------------------------------------
// Delivery
// ---------------------------------------------------------------------------

/// The disposition changes made when a handler is entered: the mask in effect
/// while it runs, the saved mask `rt_sigreturn` restores, and the stack choice.
pub(super) struct Armed {
    pub(super) handler: u64,
    pub(super) flags: u64,
    pub(super) restorer: u64,
    pub(super) mask: u64,
    pub(super) saved_mask: u64,
    pub(super) altstack: AltStack,
    pub(super) use_altstack: bool,
    pub(super) info: SigInfo,
}

/// The next pending signal thread `slot` may take, with its disposition: from
/// the thread's own set or the process's shared one, whatever the thread's
/// mask lets through. `SIGKILL` cannot be blocked and goes first: nothing (a
/// handler, a stop) may run ahead of a kill.
pub(super) fn next_deliverable(aspace: AddressSpace, slot: usize) -> Option<(u8, Disposition)> {
    with_both(aspace, slot, |state, thread| {
        let ready = (state.pending | thread.pending) & !clean_mask(thread.blocked);
        let sig = if ready & bit(SIGKILL) != 0 {
            Some(SIGKILL)
        } else {
            lowest_signal(ready)
        };
        sig.map(|sig| (sig, state.actions[sig as usize]))
    })
}

/// The status a task ending on fatal signal `sig` records: the group exit's
/// when one is in progress (every thread of a killed process reports the
/// same status), otherwise `128 + sig`.
pub(super) fn fatal_status(aspace: AddressSpace, sig: u8) -> u64 {
    with_signals(aspace, |state| state.group_exit.unwrap_or(128 + sig as u64))
}

/// The signal `status` stands for when a thread of process `aspace` ends with
/// it: `Some` for a death by signal, `None` for an exit status. Once a group
/// exit is in progress the group says which it is (`exit_group(130)` is not
/// `SIGINT`); before one, a status in `129..=192` is `128 + signal`.
pub(super) fn term_signal_of(aspace: AddressSpace, status: u64) -> Option<u8> {
    let signaled = with_signals(aspace, |state| match state.group_exit {
        Some(_) => state.group_signaled,
        None => true,
    });
    (signaled && (129..=128 + 64).contains(&status)).then(|| (status - 128) as u8)
}

/// Drop `sig` from both of thread `slot`'s pending sets (it is being ignored).
pub(super) fn clear_pending(aspace: AddressSpace, slot: usize, sig: u8) {
    with_both(aspace, slot, |state, thread| {
        state.pending &= !bit(sig);
        thread.pending &= !bit(sig);
    });
}

/// Consume `sig` into a handler on thread `slot`: clear it from pending (the
/// thread's own set first, as Linux dequeues private signals before shared
/// ones), apply the action mask (plus the signal itself unless `SA_NODEFER`),
/// arm the alternate stack, and honour `SA_RESETHAND`.
pub(super) fn arm_handler(aspace: AddressSpace, slot: usize, sig: u8) -> Option<Armed> {
    with_both(aspace, slot, |state, thread| {
        let Disposition::Handler {
            handler,
            flags,
            restorer,
            mask,
        } = state.actions[sig as usize]
        else {
            return None;
        };
        // After `rt_sigsuspend` the frame must restore the mask the suspend
        // replaced, not the temporary one the handler runs under.
        let saved_mask = thread.suspend_restore.take().unwrap_or(thread.blocked);
        // The handler is being delivered (here, or from a syscall return after
        // a deferral): a later deferral starts its clock afresh.
        thread.frame_deferred_at = 0;
        let mut next = thread.blocked | mask;
        if flags & SA_NODEFER == 0 {
            next |= bit(sig);
        }
        thread.blocked = clean_mask(next);
        let info = if thread.pending & bit(sig) != 0 {
            thread.pending &= !bit(sig);
            thread.infos[sig as usize]
        } else {
            state.pending &= !bit(sig);
            state.infos[sig as usize]
        };
        let use_altstack =
            flags & SA_ONSTACK != 0 && thread.altstack.enabled && !thread.on_altstack;
        if use_altstack {
            thread.on_altstack = true;
        }
        if flags & SA_RESETHAND != 0 {
            state.actions[sig as usize] = Disposition::Default;
        }
        Some(Armed {
            handler,
            flags,
            restorer,
            mask,
            saved_mask,
            altstack: thread.altstack,
            use_altstack,
            info,
        })
    })
}

/// Where a handler frame goes: the alternate stack when requested, otherwise
/// the interrupted stack. `None` for an alternate stack that wraps or leaves
/// user space (#223).
pub(super) fn handler_stack_top(regs: &UserRegs, armed: &Armed) -> Option<u64> {
    if armed.use_altstack {
        harden::altstack_top(armed.altstack.sp, armed.altstack.size)
    } else {
        Some(regs.rsp)
    }
}

/// Write a delivered signal's frame and return the handler entry context, or
/// `None` when no valid frame can be built (bad stack, non-user handler): the
/// caller then force-terminates the task with `SIGSEGV`, like Linux.
pub(super) fn prepare_handler(
    regs: &UserRegs,
    sig: u8,
    armed: &Armed,
    native: bool,
    slot: usize,
) -> Option<FrameResult> {
    let stack_top = handler_stack_top(regs, armed)?;
    // A non-canonical entry point would fault `sysretq` in ring 0.
    if !harden::is_user_addr(armed.handler) {
        return None;
    }
    if native {
        let mut result = build_native_frame(stack_top, regs, sig)?;
        result.rip = armed.handler;
        Some(result)
    } else {
        // `slot` may be a thread the timer sweep delivers to while another
        // runs: take its state from the right place, and give the handler a
        // clean one once the frame holds the interrupted state.
        let fp = crate::task::fpu::capture(slot);
        let result = build_linux_frame_fp(
            stack_top,
            regs,
            sig,
            armed.handler,
            armed.flags,
            armed.restorer,
            armed.mask,
            armed.saved_mask,
            &armed.info,
            &fp,
        )?;
        crate::task::fpu::reset_for(slot);
        Some(result)
    }
}

/// Copy a frame onto the syscall return path: `sysretq` will resume at
/// `regs.rip` with the saved general registers reloaded. The flags are
/// sanitised here, the one sink both signal delivery and `rt_sigreturn` use.
pub(crate) fn apply_linux_frame_syscall(regs: &UserRegs) {
    let rflags = harden::sanitize_rflags(regs.rflags);
    crate::arch::linux::set_user_return(regs.rip, regs.rsp, rflags);
    let saved = [
        (0usize, regs.r15),
        (1, regs.r14),
        (2, regs.r13),
        (3, regs.r12),
        (4, regs.rbp),
        (5, regs.rbx),
        (6, regs.rdi),
        (7, regs.rsi),
        (8, regs.rdx),
        (9, regs.r8),
        (10, regs.r9),
        (11, regs.r10),
    ];
    for (slot, value) in saved {
        crate::arch::linux::set_saved_register(slot, value);
    }
    // `sysretq` would overwrite rcx and r11 with the resume RIP and RFLAGS:
    // an `rt_sigreturn` into interrupted code must get its own back.
    crate::arch::linux::set_full_return(regs.rcx, regs.r11);
    // Keep the captured context in step so a nested delivery (or `clone`) sees
    // the handler's entry state rather than the syscall's.
    let context = crate::arch::linux::UserContext {
        rip: regs.rip,
        rflags,
        rsp: regs.rsp,
        rbx: regs.rbx,
        rbp: regs.rbp,
        r12: regs.r12,
        r13: regs.r13,
        r14: regs.r14,
        r15: regs.r15,
        rdi: regs.rdi,
        rsi: regs.rsi,
        rdx: regs.rdx,
        r8: regs.r8,
        r9: regs.r9,
        r10: regs.r10,
    };
    crate::arch::linux::set_user_context(context);
}

/// Rebuild the interrupted user context from this task's syscall-return stack.
///
/// The words pushed by `linux_syscall_entry` live on the *task's own* kernel
/// stack, so unlike the per-CPU `syscall.user_context` snapshot they cannot be
/// clobbered by another task that runs while this one is blocked inside its
/// syscall. `rax` is passed in (the syscall result the return path holds);
/// `r11`/`rcx` mirror the saved flags/rip, exactly as the `syscall` instruction
/// left them.
pub(super) fn saved_regs_from_stack(rax: u64) -> UserRegs {
    // Safety: we are inside the current task's syscall; the entry stub pushed
    // these 15 words at fixed offsets below the kernel stack top.
    let word = |slot: isize| unsafe { crate::task::sys::kernel_stack_word(slot) };
    let rsp = word(-1);
    let rflags = word(-2);
    let rip = word(-3);
    // `syscall` made rcx and r11 the resume RIP and RFLAGS, unless a context
    // restored in this same syscall (`rt_sigreturn` with another signal
    // already pending) put the interrupted code's own values in the
    // full-return slots: a frame built now must carry those.
    let (rcx, r11) = if word(-16) != 0 {
        (word(-17), word(-18))
    } else {
        (rip, rflags)
    };
    UserRegs {
        r15: word(-4),
        r14: word(-5),
        r13: word(-6),
        r12: word(-7),
        rbp: word(-8),
        rbx: word(-9),
        rdi: word(-10),
        rsi: word(-11),
        rdx: word(-12),
        r8: word(-13),
        r9: word(-14),
        r10: word(-15),
        r11,
        rcx,
        rax,
        rip,
        rsp,
        rflags,
    }
}

/// Halt the CPU until the scheduler runs another task.
pub(super) fn halt_forever() -> ! {
    // The task is done: hand the CPU on now (P1.5).
    crate::task::exit_cpu()
}

/// Park the caller while its process is stopped, resuming on `SIGCONT`. Used
/// when a delivery boundary meets a stop default. A `SIGKILL` while stopped
/// wakes the task, which returns here and dies on the pending kill; a task
/// marked `Done` some other way (a fault) halts like any other termination
/// (the scheduler has already moved on).
pub(super) fn wait_continued() {
    loop {
        let state = {
            let tasks = TASKS.lock();
            tasks[current()].as_ref().map(|task| task.state)
        };
        match state {
            Some(TaskState::Blocked {
                wait: WaitKind::Signal,
                ..
            }) => {
                // The suite has no second task to send the `SIGCONT`, and its
                // "current" task is not the one running: it plays the peer
                // instead of halting.
                #[cfg(lazyos_tests)]
                if crate::task::harness::run_nap_hook() {
                    continue;
                }
                crate::task::nap();
            }
            Some(TaskState::Done) | None => halt_forever(),
            _ => return,
        }
    }
}

/// Apply one disposition to the current task, returning the (possibly updated)
/// register context for any further pending signal. Stops park here until
/// `SIGCONT`; fatal defaults never return.
pub(super) fn apply_action(
    aspace: AddressSpace,
    slot: usize,
    sig: u8,
    disposition: Disposition,
    regs: &mut UserRegs,
) -> bool {
    let action = match disposition {
        Disposition::Ignore => {
            clear_pending(aspace, slot, sig);
            return true;
        }
        Disposition::Default => default_action(sig),
        Disposition::Handler { .. } => {
            let Some(armed) = arm_handler(aspace, slot, sig) else {
                return false;
            };
            let Some(result) = prepare_handler(regs, sig, &armed, false, slot) else {
                die_with_segv();
            };
            trace::record_signal(slot, sig, trace::Via::SyscallReturn, regs.rip, regs.rsp);
            regs.rip = result.rip;
            regs.rsp = result.rsp;
            regs.rdi = sig as u64;
            if armed.flags & SA_SIGINFO != 0 {
                regs.rsi = result.info;
                regs.rdx = result.ucontext;
            }
            return true;
        }
    };
    match action {
        DefaultAction::Ignore => clear_pending(aspace, slot, sig),
        DefaultAction::Cont => clear_pending(aspace, slot, sig),
        DefaultAction::Term | DefaultAction::Core => {
            if default_action(sig) == DefaultAction::Core {
                serial_println!("signal: task {} core-dumped on signal {sig}", current());
            }
            exit_group(aspace, 128 + sig as u64);
        }
        DefaultAction::Stop => {
            stop_process(aspace);
            wait_continued();
        }
    }
    true
}

/// Deliver pending signals on the way out of a Linux syscall. `result` is the
/// value `sysretq` would return; it is recorded as `rax` in the frame so
/// `rt_sigreturn` resumes the caller with the syscall's outcome (typically
/// `-EINTR`).
#[allow(dead_code)] // the restartable form is what the gate uses
pub fn deliver_linux(result: u64) {
    deliver_linux_restartable(result, None);
}

/// [`deliver_linux`] for a syscall that may be restarted: when `restart` is
/// the syscall's number and the call was interrupted (`-EINTR`), the first
/// handler about to run decides, as on Linux: with `SA_RESTART` the frame
/// records the `syscall` instruction itself (`rip - 2`) and the number in
/// `rax`, so returning from the handler issues the call again with its
/// original arguments (they are all callee-saved in the frame); without it
/// the caller sees `EINTR`. When the call was interrupted but no handler ran,
/// it is re-issued whatever the flags. Returns the value `rax` should hold now.
pub fn deliver_linux_restartable(result: u64, restart: Option<u64>) -> u64 {
    let Some((slot, aspace)) = current_info() else {
        return result;
    };
    let is_linux = {
        let tasks = TASKS.lock();
        tasks[slot]
            .as_ref()
            .is_some_and(|task| task.kind == Kind::Linux && task.kstack_top != 0)
    };
    if !is_linux {
        return result;
    }
    // The saved registers are read only once a handler needs a frame: a
    // pending signal whose action is to ignore it needs none.
    let mut regs: Option<UserRegs> = None;
    let mut restart = restart_plan(result, restart);
    while let Some((sig, disposition)) = next_deliverable(aspace, slot) {
        if default_action(sig) == DefaultAction::Stop && disposition == Disposition::Default {
            stop_process(aspace);
            wait_continued();
            continue;
        }
        let Disposition::Handler { flags, .. } = disposition else {
            apply_action(aspace, slot, sig, disposition, &mut UserRegs::default());
            continue;
        };
        let frame = regs.get_or_insert_with(|| saved_regs_from_stack(result));
        rewind_for_restart(frame, flags, &mut restart);
        apply_action(aspace, slot, sig, disposition, frame);
    }
    // An interrupted call on whose thread no handler ran (the signal was
    // ignored, a stop and continue, or a sibling thread took it) is issued
    // again, as Linux does for `ERESTARTSYS`/`ERESTARTNOHAND`.
    let mut result = result;
    if let Some(nr) = restart {
        let frame = regs.get_or_insert_with(|| saved_regs_from_stack(result));
        rewind_unhandled(frame, nr);
        result = nr;
    }
    if let Some(regs) = regs {
        apply_linux_frame_syscall(&regs);
    }
    // `rt_sigsuspend` woke without a handler frame consuming its saved mask (the
    // signal's action ignored it): the original mask comes back now.
    suspend_end_for(slot);
    result
}

/// Point the frame back at the `syscall` instruction (two bytes before the
/// resume address) with the call's number in `rax`, so the call runs again
/// with its original arguments.
pub fn rewind_unhandled(frame: &mut UserRegs, nr: u64) {
    /// `syscall` is two bytes (`0f 05`).
    const SYSCALL_LEN: u64 = 2;
    frame.rip -= SYSCALL_LEN;
    frame.rax = nr;
}

/// The syscall a handler may restart: `restart` (the number of a call Linux
/// restarts) only when the call was interrupted (`-EINTR`).
pub fn restart_plan(result: u64, restart: Option<u64>) -> Option<u64> {
    const EINTR: u64 = (-4i64) as u64;
    restart.filter(|_| result == EINTR)
}

/// The first handler about to run decides the restart (`restart` is taken
/// either way): with `SA_RESTART` its frame resumes at the `syscall`
/// instruction (`rip - 2`) with the number back in `rax`, so the call is
/// issued again; without it the frame keeps `-EINTR`.
pub fn rewind_for_restart(frame: &mut UserRegs, flags: u64, restart: &mut Option<u64>) {
    /// `syscall` is two bytes (`0f 05`).
    const SYSCALL_LEN: u64 = 2;
    if let Some(nr) = restart.take() {
        if flags & SA_RESTART != 0 {
            frame.rip -= SYSCALL_LEN;
            frame.rax = nr;
        }
    }
}
