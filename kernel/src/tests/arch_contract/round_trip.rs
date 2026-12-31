//! S7, a real round trip through every gate. It runs the backend's ring-3
//! program (`tests::x86::trap_program`, the one backend-specific piece:
//! machine code, so this file is built for x86-64 only until another
//! backend has its program) as a real task: it holds a known value in every
//! register across Linux syscalls, native syscalls and timer preemption
//! while the kernel keeps sending it a signal whose handler clobbers every
//! register before `rt_sigreturn`. A frame accessor that loses a register,
//! an argument in the wrong slot, or a return path that drops `rcx`/`r11`
//! fails the program's checks.

use super::*;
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
pub(in crate::tests) struct Runner {
    pub(in crate::tests) slot: usize,
    page: *mut u8,
}

impl Runner {
    /// The word at `offset` of the program's page.
    pub(in crate::tests) fn word(&self, offset: usize) -> u32 {
        // SAFETY: `page` is the task's code frame through the physical map,
        // alive until the task is ended, and `at` is a word inside it.
        // Volatile: ring 3 writes it.
        unsafe { self.at(offset).read_volatile() }
    }

    /// Set the word at `offset`, which only the test writes.
    pub(in crate::tests) fn set_word(&self, offset: usize, value: u32) {
        // SAFETY: as `word`.
        unsafe { self.at(offset).write_volatile(value) }
    }

    fn at(&self, offset: usize) -> *mut u32 {
        assert!(offset.is_multiple_of(4) && offset < PAGE_SIZE as usize);
        self.page.wrapping_add(offset).cast()
    }

    fn result(&self) -> u32 {
        self.word(RESULT)
    }

    /// Let the program finish once the timer sweep has entered its handler.
    fn release_after_a_sweep(&self) {
        if crate::task::trace::paths::deliveries(self.slot).1 > 0 {
            self.set_word(RELEASE, 1);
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
    with_tasks(&Program::with_entries(entries), count, wait)
}

/// Run `body` over `count` tasks that run `program` from ring 3 with
/// `SIGUSR1` handled, then end and reap them.
pub(in crate::tests) fn with_tasks(
    program: &Program,
    count: usize,
    body: impl FnOnce(&[Runner]) -> Result<(), String>,
) -> Result<(), String> {
    task::register_kernel();
    task::harness::reset();
    task::harness::switch_current(task::KERNEL_TASK);
    task::set_blocked(false);
    // These are ring-3 tasks: check their pointers for real, from before the
    // first can run.
    let trusted = crate::user_ptr::set_trust_kernel_pointers(false);
    let mut runners = Vec::new();
    let mut outcome = Ok(());
    for _ in 0..count {
        match spawn(program) {
            Ok(runner) => runners.push(runner),
            Err(error) => {
                outcome = Err(error);
                break;
            }
        }
    }
    if outcome.is_ok() {
        outcome = body(&runners);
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
