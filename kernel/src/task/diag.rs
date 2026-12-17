//! The scheduler's half of the hang report (issue #382).
//!
//! A boot that hangs with interrupts off prints nothing, so the NMI handler
//! (`arch::nmi`) asks this module for what only the scheduler knows: which
//! task the last timer tick interrupted and where, and every task's state and
//! saved context. Everything here is callable from NMI context: no heap, no
//! blocking lock (the task table is only `try_lock`ed), output through the
//! caller's lock-free writer.

use core::fmt::{self, Write};
use core::sync::atomic::{AtomicU64, Ordering};

use super::{signal::saved_frame, Task, TaskState, TASKS};
use crate::mem::PAGE_SIZE;

/// Stack words printed above a task's kernel-mode saved context.
const TASK_STACK_WORDS: usize = 16;

/// Stack words printed above the context the last tick interrupted.
const TICK_STACK_WORDS: usize = 32;

/// The context the most recent timer tick interrupted: tick, slot, pc,
/// whether it was user code, flags, sp. Written by every tick (six relaxed stores), read only by the
/// report: when the scheduler itself is what hangs, this is the only record
/// of the code the tick preempted.
static LAST_TICK: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

/// Record the context a timer tick interrupted. `rsp` is the frame the tick
/// saved for `slot`.
pub(super) fn note_tick(slot: usize, rsp: u64) {
    // `rsp` is the frame the scheduler gate just saved for `slot`.
    // SAFETY: `rsp` is the frame the gate saved for the interrupted context.
    let frame = unsafe { saved_frame(rsp) };
    let tick = crate::task::TICKS.load(Ordering::Relaxed);
    let user = u64::from(frame.user_mode());
    let record = [
        tick,
        slot as u64,
        frame.pc(),
        user,
        frame.flags(),
        frame.sp(),
    ];
    for (cell, value) in LAST_TICK.iter().zip(record) {
        cell.store(value, Ordering::Relaxed);
    }
}

/// Whether the last timer tick interrupted ring-0 code.
#[cfg(lazyos_tests)]
pub(super) fn last_tick_in_kernel() -> bool {
    LAST_TICK[3].load(Ordering::Relaxed) == 0
}

/// Whether the task table lock is held right now.
pub fn table_locked() -> bool {
    TASKS.is_locked()
}

/// Whether a tick that interrupted the kernel context saved at `rsp` (from
/// user code when `from_user`) finds the task table held. That context is the holder
/// (this CPU holds the entry lock, so no other CPU runs kernel code), and
/// the scheduler would spin on the table forever: a kernel path took it
/// with interrupts on, against the #382 rule. Test kernels count the tick
/// and skip it (`harness::take_table_holder_ticks`), so a case fails
/// instead of hanging; any other kernel panics with the interrupted `rip`.
pub fn tick_finds_table_held(from_user: bool, rsp: u64) -> bool {
    if from_user || !TASKS.is_locked() {
        return false;
    }
    #[cfg(lazyos_tests)]
    {
        let _ = rsp;
        super::harness::note_table_held_tick();
        true
    }
    #[cfg(not(lazyos_tests))]
    table_held_at_tick(rsp)
}

#[cfg(not(lazyos_tests))]
#[cold]
fn table_held_at_tick(rsp: u64) -> ! {
    // SAFETY: `rsp` is the frame the gate saved for the interrupted context.
    let rip = unsafe { saved_frame(rsp) }.pc();
    panic!(
        "tick: CPU{} interrupted rip {rip:#x} holding the task table (taken with interrupts on)",
        crate::arch::cpu::id()
    )
}

/// Print the scheduler's view: the last tick's interrupted context and one
/// line per task (plus its kernel stack when it was saved in ring 0).
pub fn write_report(out: &mut impl Write) -> fmt::Result {
    let [tick, slot, rip, user, rflags, rsp] = LAST_TICK
        .each_ref()
        .map(|cell| cell.load(Ordering::Relaxed));
    writeln!(
        out,
        "HANG:LASTTICK tick={tick} slot={slot} rip={rip:#x} user={user} rflags={rflags:#x} rsp={rsp:#x}"
    )?;
    // A tick that preempted ring-0 code (IF=1 there) is the prime suspect
    // for a held lock: its stack shows the call chain holding it.
    if tick != 0 && user == 0 {
        write_stack(out, slot as usize, rsp, TICK_STACK_WORDS)?;
    }
    // A held table is itself evidence (a holder preempted or spinning); its
    // contents may be mid-update, so they are not read.
    let Some(tasks) = TASKS.try_lock() else {
        return writeln!(out, "HANG:TASKS table locked; rows unavailable");
    };
    let current = super::current();
    for (slot, task) in tasks.iter().enumerate() {
        if let Some(task) = task {
            write_task(out, slot, task, slot == current)?;
        }
    }
    Ok(())
}

/// One task's line, and its kernel stack when its saved context is ring 0
/// (a task parked inside a syscall, or the kernel mux preempted mid-work).
fn write_task(out: &mut impl Write, slot: usize, task: &Task, current: bool) -> fmt::Result {
    write!(out, "HANG:TASK slot={slot} name={} ", task.name)?;
    match task.state {
        TaskState::Runnable => write!(out, "state=runnable")?,
        TaskState::Done => write!(out, "state=done")?,
        TaskState::Blocked { wait, deadline } => {
            write!(out, "state=blocked({wait:?}, deadline={deadline:?})")?
        }
    }
    write!(
        out,
        " class={:?} pass={} cpu={} wake={:?}",
        task.class, task.pass, task.cpu_ticks, task.wake_reason
    )?;
    if task.frame == 0 || task.frame >= u64::MAX - crate::arch::exec::FRAME_BYTES {
        return writeln!(out, " frame=none");
    }
    // A non-zero `Task::frame` is a frame the scheduler saved on the task's
    // kernel stack (or bootstrapped at spawn), mapped in every address space;
    // the running task's frame is stale but still readable memory of that
    // stack.
    // SAFETY: `task.frame` is a whole saved frame on the task's own kernel stack, read under the
    // task table; for the running task it is its last (stale) one, as the note above says.
    let frame = unsafe { saved_frame(task.frame) };
    let (rip, user, rflags, rsp) = (frame.pc(), frame.user_mode(), frame.flags(), frame.sp());
    writeln!(
        out,
        " frame={:#x} rip={rip:#x} user={user} rflags={rflags:#x} rsp={rsp:#x}{}",
        task.frame,
        if current {
            " (current: frame is stale)"
        } else {
            ""
        }
    )?;
    if !user && !current {
        write_stack(out, slot, rsp, TASK_STACK_WORDS)?;
    }
    Ok(())
}

/// The kernel stack holding `addr`, as `(slot, top)`.
pub fn kstack_of(addr: u64) -> Option<(usize, u64)> {
    super::kstack::holder_of(addr)
}

/// Bytes of `slot`'s kernel stack that were ever written: the distance from
/// its top to the lowest non-zero word. A stack is zero when its task is
/// created, so this is that task's high-water mark; a value equal to the
/// stack size means the stack was used (or overflowed) down to its last word.
pub fn kstack_high_water(slot: usize) -> u64 {
    super::kstack::high_water(slot)
}

/// Stack words printed above a fatal fault's frame (the frame itself is 21
/// words; what sat above it is what a smashed return address came from).
const FAULT_STACK_WORDS: u64 = 128;

/// Print, for a fatal ring-0 fault with its saved frame at `frame`, which
/// kernel stack the frame is on, the high-water marks of that stack and its
/// neighbours (a stack is a heap block, so an overflow lands in whatever lies
/// below it), and the words from the frame towards the stack top. Serial only and without
/// the heap (the faulting code may hold its lock); the kernel halts right
/// after.
pub fn print_kstack_report(frame: u64) {
    let Some((slot, top)) = kstack_of(frame) else {
        crate::serial_println!("kernel: frame {frame:#x} is on no task kernel stack");
        return;
    };
    crate::serial_println!(
        "kernel: frame on kstack slot={slot} top={top:#x} depth={} size={}",
        top - frame,
        super::KSTACK_SIZE
    );
    for neighbour in slot.saturating_sub(1)..=(slot + 1).min(super::MAX_TASKS - 1) {
        crate::serial_println!(
            "kernel: kstack slot={neighbour} high_water={} of {}",
            kstack_high_water(neighbour),
            super::KSTACK_SIZE
        );
    }
    let end = top.min(frame + FAULT_STACK_WORDS * 8);
    let mut addr = frame;
    while addr + 4 * 8 <= end {
        // SAFETY: `[frame, top)` is the live part of this kernel stack.
        let words: [u64; 4] = core::array::from_fn(|index| unsafe {
            core::ptr::read_volatile((addr + index as u64 * 8) as *const u64)
        });
        crate::serial_println!(
            "kernel: stack {addr:#x}: {:#018x} {:#018x} {:#018x} {:#018x}",
            words[0],
            words[1],
            words[2],
            words[3]
        );
        addr += 4 * 8;
    }
    while addr < end {
        // SAFETY: as above; the tail of the range, under four words.
        let word = unsafe { core::ptr::read_volatile(addr as *const u64) };
        crate::serial_println!("kernel: stack {addr:#x}: {word:#018x}");
        addr += 8;
    }
}

/// Slots that hold a kernel stack right now (test builds).
#[cfg(lazyos_tests)]
pub fn live_kstacks() -> usize {
    super::kstack::live_count()
}

/// Hang reports printed to the end since boot (all CPUs).
static REPORTS: AtomicU64 = AtomicU64::new(0);

/// The CPU's hang report (`arch::nmi` on x86-64) printed its last line.
pub fn note_report_done() {
    REPORTS.fetch_add(1, Ordering::Release);
}

/// Hang reports printed to the end since boot: a CPU that asked another for
/// one (the entry lock's watchdog, `smp::Ipi::Report`) waits for this to
/// move before panicking.
#[cfg_attr(not(lazyos_smp), allow(dead_code))]
pub fn reports_done() -> u64 {
    REPORTS.load(Ordering::Acquire)
}

/// Print up to `max` words from `rsp` upward, four per line, stopping at the
/// end of `rsp`'s page. `rsp` must be a ring-0 stack pointer of a live
/// context (the NMI's own frame, or one the scheduler saved): its page holds
/// that stack's newest words, so it is mapped. A page-aligned `rsp` may sit
/// at the very top of its stack, with nothing mapped above, so it is skipped.
pub fn write_stack(out: &mut impl Write, slot: usize, rsp: u64, max: usize) -> fmt::Result {
    if rsp.is_multiple_of(PAGE_SIZE) || !rsp.is_multiple_of(8) {
        return writeln!(out, "HANG:STACK slot={slot} rsp={rsp:#x} (not dumped)");
    }
    let words = (((PAGE_SIZE - rsp % PAGE_SIZE) / 8) as usize).min(max);
    for line in (0..words).step_by(4) {
        let base = rsp + line as u64 * 8;
        write!(out, "HANG:STACK slot={slot} {base:#x}:")?;
        for index in line..(line + 4).min(words) {
            // SAFETY: `index < words` keeps the read inside `rsp`'s page,
            // which the contract above guarantees is mapped stack memory.
            let word = unsafe { core::ptr::read_volatile((rsp + index as u64 * 8) as *const u64) };
            write!(out, " {word:#018x}")?;
        }
        writeln!(out)?;
    }
    Ok(())
}
