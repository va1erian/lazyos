//! S7, traps and execution: the context a new task starts from, the frame
//! accessors, and a real round trip through every gate.
//!
//! The first cases build frames with `exec::new_*context` and read them back
//! through `TrapFrame` and `UserContext`, naming no register. The round trip
//! runs the backend's ring-3 program (`tests::x86::trap_program`, the one
//! backend-specific piece: machine code) as a real task: it holds a known
//! value in every register across Linux syscalls, native syscalls and timer
//! preemption while the kernel keeps sending it a signal whose handler
//! clobbers every register before `rt_sigreturn`. A frame accessor that
//! loses a register, an argument in the wrong slot, or a return path that
//! drops `rcx`/`r11` fails the program's checks.

use super::*;
use crate::arch::exec;
use crate::arch::trap::{TrapFrame, UserContext};
use crate::mem::layout::PAGE_SIZE;
use crate::mem::vma::{Kind as VmaKind, Prot};
use crate::task::signal::{self, SigInfo};
use crate::tests::x86::trap_program::Program;

/// Where the program runs (as `gs_suite::spawn_user` maps it).
const CODE: u64 = 0x0060_0000;
/// Its result word, at `CODE + 0xF00` (see the program's docs).
const RESULT: usize = 0xF00;
/// The word the test sets to let the program finish (see its docs).
const RELEASE: usize = 0xF20;
/// The result of a program whose every check held.
const PASSED: u32 = 42;
/// The program's own stack: clear of its page, room for nested frames.
const STACK_BASE: u64 = 0x0070_0000;
const STACK_TOP: u64 = STACK_BASE + 16 * PAGE_SIZE;

/// A kernel stack stand-in the contexts are built on.
fn stack() -> (Vec<u64>, u64) {
    let words = alloc::vec![0u64; 64];
    let top = words.as_ptr() as u64 + 64 * 8;
    (words, top & !0xF)
}

/// A new user context resumes in user mode at its entry with its stack, and
/// a context written into the frame reads back unchanged.
pub fn context_round_trips_through_a_frame() -> Result<(), String> {
    let (_words, top) = stack();
    // SAFETY: `top` ends a buffer this case owns and nothing runs on.
    let base = unsafe { exec::new_context(top, 0x0040_1000, 0x0050_0000) };
    check!(
        base < top && top - base == exec::FRAME_BYTES,
        "frame at {base:#x}"
    );
    // SAFETY: the frame just built.
    let frame = unsafe { TrapFrame::saved(base) };
    check!(frame.user_mode(), "a new program's frame is not a user one");
    check!(frame.pc() == 0x0040_1000, "pc {:#x}", frame.pc());
    check!(frame.sp() == 0x0050_0000, "sp {:#x}", frame.sp());
    let mut ctx = frame.user_context();
    check!(ctx.ret() == 0 && ctx.arg(0) == 0, "registers not zero");
    ctx.enter_handler(
        0x0040_2000,
        0x0050_1000,
        0x0040_3000,
        7,
        Some((0x1234, 0x5678)),
    );
    ctx.set_ret(0x99);
    frame.set_user_context(&ctx);
    let back = frame.user_context();
    check!(
        back == ctx,
        "context changed through the frame: {back:?} vs {ctx:?}"
    );
    check!(
        back.arg(0) == 7 && back.arg(1) == 0x1234 && back.arg(2) == 0x5678,
        "handler arguments {:#x} {:#x} {:#x}",
        back.arg(0),
        back.arg(1),
        back.arg(2)
    );
    check!(
        frame.pc() == 0x0040_2000 && frame.sp() == 0x0050_1000,
        "pc/sp"
    );
    Ok(())
}

/// A thread starts from its creator's context returning 0 on its own stack;
/// a kernel context runs in kernel mode at its entry.
pub fn thread_and_kernel_contexts() -> Result<(), String> {
    let (_words, top) = stack();
    let mut creator = UserContext::default();
    creator.enter_handler(0x0040_3000, 0x0050_2000, 0x0040_4000, 1, Some((2, 3)));
    creator.set_ret(0x55);
    // SAFETY: as in `context_round_trips_through_a_frame`.
    let base = unsafe { exec::new_thread_context(top, &creator, 0x0050_4000) };
    // SAFETY: the frame just built.
    let child = unsafe { TrapFrame::saved(base) }.user_context();
    check!(child.ret() == 0, "the child does not see 0 returned");
    check!(child.pc() == creator.pc(), "child pc {:#x}", child.pc());
    check!(child.sp() == 0x0050_4000, "child sp {:#x}", child.sp());
    check!(
        (0..3).all(|n| child.arg(n) == creator.arg(n)),
        "the child lost its creator's argument registers"
    );
    // SAFETY: as above.
    let base = unsafe { exec::new_kernel_context(top, 0xffff_8000_0010_0000) };
    // SAFETY: the frame just built.
    let frame = unsafe { TrapFrame::saved(base) };
    check!(!frame.user_mode(), "a kernel context says user mode");
    check!(
        frame.pc() == 0xffff_8000_0010_0000,
        "kernel pc {:#x}",
        frame.pc()
    );
    check!(
        frame.sp() < top && frame.sp() >= base,
        "kernel sp {:#x}",
        frame.sp()
    );
    Ok(())
}

/// Restarting a syscall puts its number back and moves the pc back.
pub fn restart_rewinds_the_call() -> Result<(), String> {
    let mut ctx = UserContext::default();
    ctx.set_pc(0x0040_1002);
    ctx.set_ret(-4i64 as u64);
    ctx.restart_syscall(61);
    check!(ctx.syscall_nr() == 61, "nr {}", ctx.syscall_nr());
    check!(ctx.pc() < 0x0040_1002, "pc {:#x} not rewound", ctx.pc());
    Ok(())
}

/// One task: every register survives syscalls, preemption and a handler that
/// clobbers them all, entered at least 12 times, on a syscall's return and
/// from the timer sweep.
pub fn frames_round_trip_through_syscall_and_signal() -> Result<(), String> {
    run(1, 12)
}

/// Soak: six tasks at once, each taking 40 handler entries while the others
/// preempt it.
pub fn soak() -> Result<(), String> {
    run(6, 40)
}

/// A forked task running the program from ring 3, with `SIGUSR1` handled.
struct Runner {
    slot: usize,
    page: *mut u8,
}

impl Runner {
    fn result(&self) -> u32 {
        // SAFETY: `page` is the task's code frame through the physical map,
        // alive until the task is ended; `RESULT` is inside it, 4-aligned.
        // Volatile: ring 3 writes it.
        unsafe { (self.page.add(RESULT) as *const u32).read_volatile() }
    }

    /// Let the program finish once the timer sweep has entered its handler.
    fn release_after_a_sweep(&self) {
        if crate::task::trace::paths::deliveries(self.slot).1 > 0 {
            // SAFETY: as `result`; `RELEASE` is inside the page, 4-aligned,
            // and only the test writes it.
            unsafe { (self.page.add(RELEASE) as *mut u32).write_volatile(1) }
        }
    }
}

fn spawn(program: &Program) -> Result<Runner, String> {
    let slot = task::spawn_fork().map_err(|error| format!("fork: {error}"))?;
    let aspace = task::harness::aspace(slot).ok_or("the task has no table")?;
    prepare(slot, aspace, program).inspect_err(|_| {
        // A half-built child must not run: end and reap it.
        signal::terminate_process(aspace, 0);
        let _ = task::reap_child_slot(slot);
    })
}

/// Map `program` and its stack into the forked `slot` and point it there.
fn prepare(slot: usize, aspace: mem::AddressSpace, program: &Program) -> Result<Runner, String> {
    let pages = process::map_range_kind(
        aspace,
        CODE,
        CODE + PAGE_SIZE,
        Prot::READ | Prot::WRITE | Prot::EXEC,
        VmaKind::Anon,
    )
    .map_err(|error| format!("map the program: {error}"))?;
    process::map_range_kind(
        aspace,
        STACK_BASE,
        STACK_TOP,
        Prot::READ | Prot::WRITE,
        VmaKind::Anon,
    )
    .map_err(|error| format!("map the stack: {error}"))?;
    let (_, phys) = *pages.first().ok_or("no code page")?;
    check!(
        program.code.len() <= RESULT,
        "the program overlaps its result"
    );
    let page = mem::phys_view(crate::mem::PhysAddr::new(phys), PAGE_SIZE as usize);
    // SAFETY: `phys` is the frame just allocated for the task, reached
    // through the physical-memory map; the program fits below the result.
    unsafe {
        core::ptr::write_bytes(page, 0, PAGE_SIZE as usize);
        core::ptr::copy_nonoverlapping(program.code.as_ptr(), page, program.code.len());
    }
    check!(
        task::harness::set_user_frame(slot, CODE, STACK_TOP - 8),
        "could not point the task at its program"
    );
    signal::set_action(
        slot,
        signal::SIGUSR1,
        signal::Disposition::Handler {
            handler: CODE + program.handler,
            flags: signal::SA_SIGINFO | signal::SA_RESTORER,
            restorer: CODE + program.restorer,
            mask: 0,
        },
    )
    .map_err(|error| format!("sigaction: {error:?}"))?;
    Ok(Runner { slot, page })
}

/// Run `count` tasks until each took `entries` handler entries and passed,
/// sending each a `SIGUSR1` every tick.
fn run(count: usize, entries: u32) -> Result<(), String> {
    task::register_kernel();
    task::harness::reset();
    task::harness::switch_current(task::KERNEL_TASK);
    task::set_blocked(false);
    let program = Program::with_entries(entries);
    // These are ring-3 tasks: check their pointers for real, from before the
    // first can run.
    let trusted = crate::user_ptr::set_trust_kernel_pointers(false);
    let mut runners = Vec::new();
    let mut outcome = Ok(());
    for _ in 0..count {
        match spawn(&program) {
            Ok(runner) => runners.push(runner),
            Err(error) => {
                outcome = Err(error);
                break;
            }
        }
    }
    if outcome.is_ok() {
        outcome = wait(&runners);
    }
    for runner in &runners {
        if let Some(aspace) = task::harness::aspace(runner.slot) {
            signal::terminate_process(aspace, 0);
        }
    }
    // Reap them: a runner ended inside a syscall finishes on its way out,
    // and the kernel task must be left with no child for the next suite.
    for runner in &runners {
        let mut reaped = false;
        for _ in 0..2000 {
            if task::reap_child_slot(runner.slot).is_some() {
                reaped = true;
                break;
            }
            task::wait_sleep(task::ticks() + 1);
        }
        if !reaped && outcome.is_ok() {
            outcome = Err(format!("task {} was never reaped", runner.slot));
        }
    }
    task::reclaim_pending();
    crate::user_ptr::set_trust_kernel_pointers(trusted);
    signal::harness::reset();
    outcome
}

fn wait(runners: &[Runner]) -> Result<(), String> {
    for _ in 0..40_000 {
        task::wait_sleep(task::ticks() + 1);
        let results: Vec<u32> = runners.iter().map(Runner::result).collect();
        for (runner, &result) in runners.iter().zip(&results) {
            check!(
                result == 0 || result == PASSED,
                "task {}: the program failed with {result:#x} (0x100 | stage: a \
                 register lost in that stage's round trip; 0x200: wrong handler arguments)",
                runner.slot
            );
            runner.release_after_a_sweep();
            if result == 0 {
                // Merges with one still pending; the handler blocks it.
                let _ = signal::send_tid(
                    task::KERNEL_TASK,
                    runner.slot,
                    signal::SIGUSR1,
                    SigInfo::kernel(),
                );
            }
        }
        if results.iter().all(|&r| r == PASSED) {
            return both_paths_ran(runners);
        }
    }
    let results: Vec<u32> = runners.iter().map(Runner::result).collect();
    Err(format!("the programs did not finish (results {results:?})"))
}

/// Every runner took a handler frame written on a syscall's return (the
/// `syscall` frame rewritten in place) and one written by the timer sweep
/// (the scheduler gate's frame): the round trip covered both.
fn both_paths_ran(runners: &[Runner]) -> Result<(), String> {
    for runner in runners {
        let (syscall_return, timer_sweep) = crate::task::trace::paths::deliveries(runner.slot);
        check!(
            syscall_return > 0 && timer_sweep > 0,
            "task {}: {syscall_return} entries on a syscall return, {timer_sweep} from the \
             timer sweep (both paths must run)",
            runner.slot
        );
    }
    Ok(())
}
