//! The scheduler entry ISRs that drive preemption and blocking.
//!
//! Two gates share one body: [`timer_isr`] (PIT IRQ0, vector 32) and
//! [`yield_isr`] (vector [`YIELD_VECTOR`], raised by `WaitQueue::wait` when a
//! task parks). Both save the general-purpose registers, call
//! [`super::schedule`], then resume the returned stack. `schedule` may switch
//! to a different task/address space, so the `mov rsp, rax` below is what
//! actually performs the switch.
//!
//! A tick that lands in an interrupt window (`latency::window`) goes to
//! `window_tick` instead and resumes the interrupted stack unchanged.
//!
//! The second argument to `schedule` tells a real timer tick (advance the
//! clock, acknowledge the PIC, charge CPU time) apart from a voluntary
//! reschedule, which must do none of those (issue #338): a park is not 10 ms
//! of wall time, and an EOI without a pending IRQ0 is spurious.
//!
//! Each entry pushes `rax` first and only then clobbers `eax` with its flag,
//! so the saved frame layout (r15 .. rax, then the CPU's interrupt frame) is
//! identical for both gates and a task parked by one can be resumed by the
//! other.
//!
//! Both gates clear the direction flag before calling into Rust (issue #405):
//! an interrupt gate leaves `RFLAGS.DF` as the interrupted code had it, and
//! user code legitimately runs with it set (musl's `memmove` copies backwards
//! with `std; rep movsb; cld`). The kernel's `memcpy`/`memset` are
//! `rep movs`/`rep stos` that assume DF clear, so a tick landing in that
//! window made every struct move in `schedule` write *below* its destination,
//! smashing return addresses on the kernel stack. `iretq` restores the
//! caller's flags, so the clear is invisible to the interrupted code. The
//! `syscall` entry needs nothing: `IA32_FMASK` clears DF (`arch::linux`).

// Frame layout, `cld` and switch-order contract: docs/architecture/tasks.md,
// "Entry stub contract".
use core::arch::global_asm;

/// IDT vector of the voluntary-reschedule gate. Distinct from the PIT (32),
/// the PIC lines (32..48) and the native syscall gate (0x80). Installed with
/// DPL 0, so only kernel code can raise it.
pub const YIELD_VECTOR: u8 = 0x81;

// Each label swaps `%gs` first on a ring-3 `CS` (`arch::gsgate`); the exit
// tests the resumed frame, which after a switch is another task's.
global_asm!(
    concat!(
        r#"
    .global timer_isr
    timer_isr:
"#,
        crate::gs_entry_swap_on_user_cs!(),
        r#"
        push rax
        mov eax, 1
        jmp 2f

    .global yield_isr
    yield_isr:
"#,
        crate::gs_entry_swap_on_user_cs!(),
        r#"
        push rax
        xor eax, eax

    2:
        push rbx
        push rcx
        push rdx
        push rsi
        push rdi
        push rbp
        push r8
        push r9
        push r10
        push r11
        push r12
        push r13
        push r14
        push r15

        /* The interrupted code may run with the direction flag set (musl's
           memmove does `std; rep movsb; cld`); the kernel's memcpy/memset
           assume it clear. A hardware gate does not clear DF and iretq
           restores the caller's flags, so clearing it here costs nothing
           (issue #405). */
        cld
        mov rdi, rsp
        mov esi, eax
        /* A tick inside an interrupt window (`latency::window`) only counts
           and acknowledges: the window may hold any lock, so `schedule`
           (which takes the task table) must not run, and nothing switches.
           The flag is this CPU's (`arch::percpu`, read through `%gs`). */
        test eax, eax
        jz 3f
        cmp byte ptr gs:[{off_window_open}], 0
        je 3f
        call window_tick
        jmp 4f
    3:
        call schedule
        mov rsp, rax
    4:
        pop r15
        pop r14
        pop r13
        pop r12
        pop r11
        pop r10
        pop r9
        pop r8
        pop rbp
        pop rdi
        pop rsi
        pop rdx
        pop rcx
        pop rbx
        pop rax
"#,
        crate::gs_exit_swap_on_user_cs!(),
        r#"
        iretq

    /* Resume a saved kernel frame with no gate in front of it: an AP's first
       switch into its idle context (`task::idle::start_ap`). The frame is
       ring 0's, so the tail swaps nothing. */
    .global task_resume_frame
    task_resume_frame:
        mov rsp, rdi
        jmp 4b
    "#
    ),
    off_window_open = const crate::arch::percpu::OFF_WINDOW_OPEN,
);

extern "C" {
    /// Entry point referenced by the IDT for the PIT (vector 32).
    pub fn timer_isr();
    /// Entry point referenced by the IDT for voluntary reschedules
    /// ([`YIELD_VECTOR`]).
    pub fn yield_isr();
    /// Load `rsp` (a frame `task::switch` saved or `task::idle` built) and
    /// restore it as the gates' tail does; never returns.
    pub fn task_resume_frame(rsp: u64) -> !;
}

/// Per slot: the task is inside [`yield_now`] (switched out by its own call,
/// not preempted by the timer).
static YIELDING: [core::sync::atomic::AtomicBool; super::MAX_TASKS] =
    [const { core::sync::atomic::AtomicBool::new(false) }; super::MAX_TASKS];

/// Whether task `slot` is in [`yield_now`]: a runnable task in it was switched
/// out by an interrupt stub's `preempt_point` on its way back to user mode,
/// not by the timer while it ran kernel code (`SCHED:STUCK`).
pub fn yielding(slot: usize) -> bool {
    YIELDING
        .get(slot)
        .is_some_and(|flag| flag.load(core::sync::atomic::Ordering::Relaxed))
}

/// Test builds: pretend `slot` is (or is not) inside [`yield_now`].
#[cfg(lazyos_tests)]
pub fn set_yielding_for_test(slot: usize, on: bool) {
    YIELDING[slot].store(on, core::sync::atomic::Ordering::Relaxed);
}

/// Enter the scheduler voluntarily: the caller has already marked itself
/// blocked (or wants to give up the CPU) and resumes here when picked again.
///
/// Does not advance the tick counter, acknowledge the PIC, or charge a CPU
/// tick; deadline expiry and task selection run exactly as on a tick.
pub fn yield_now() {
    let me = super::current();
    YIELDING[me].store(true, core::sync::atomic::Ordering::Relaxed);
    // Other tasks run meanwhile: the caller's interrupts-off span ends here
    // and, if it had one, starts again when it is picked (`latency::irqoff`).
    crate::latency::irqoff::paused(|| {
        crate::perf::irqoff_pause();
        // SAFETY: `arch::idt::init` installs `yield_isr` at `YIELD_VECTOR`
        // (0x81). The gate saves a full interrupt frame and restores it with
        // `iretq`, so control returns here with every register intact.
        unsafe { x86_64::instructions::interrupts::software_interrupt::<0x81>() };
        crate::perf::irqoff_resume();
    });
    YIELDING[me].store(false, core::sync::atomic::Ordering::Relaxed);
}
