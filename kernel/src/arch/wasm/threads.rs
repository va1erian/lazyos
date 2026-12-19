//! A Worker per task (stage WA2, docs/arch-abstraction-plan.md 5.2).
//!
//! WebAssembly cannot save one task's stack and resume another's on the same
//! thread, so every task runs on a host thread of its own: an instance of the
//! kernel module on the one shared memory, its stack pointer on the task's
//! kernel stack. The CPU is a baton. Exactly one Worker runs kernel or
//! program code at a time (this backend is one CPU, `smp::count() == 1`);
//! the others are parked in [`hand_over`], each on its slot's turn word in
//! kernel memory (`Atomics.wait` in the host's `take_turn`, which returns
//! only once the word names the Worker's own frame). A switch is: the
//! scheduler picks a frame, the Worker that parked at it is woken (or, for a
//! context that never ran, the host starts one), and the caller parks until
//! its own frame is picked again. Nothing polls, and no other Worker runs
//! kernel code meanwhile (one woken for another frame waits again inside
//! the host), so the single-CPU kernel's rule "interrupts off means nobody
//! else is here" holds as it does on a PC.
//!
//! A Worker is identified by the frame it parked at, not by its slot alone:
//! the suite can make a slot current on the boot Worker
//! (`task::harness::switch_current`), so two Workers may wait on one slot's
//! word, and the wake names which one runs. A slot handed to a new task
//! (`exec::forget`) retires the Worker its last task left parked: the
//! slot's generation moves on and the slot's word is notified, so that
//! Worker wakes, sees it is stale and leaves its wait without running
//! kernel code; the host then keeps it for the next task it starts.
//! Workers are recycled, not ended: Node's Worker start and teardown,
//! thousands of times over (a spawn and exit soak), now and then never
//! brought a new Worker up, which stopped the run. The one exception is a
//! Worker with a program's frames under its wait (WA2b): it is not unwound
//! but stopped there, and the host ends it.

use super::trap::{frame_at, Frame};
use crate::mem::AddressSpace;
use crate::platform::host;
use crate::task::MAX_TASKS;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

/// Per slot: the frame (its memory offset) whose Worker may run now; 0 for
/// none. A woken Worker takes its turn back to 0.
static TURN: [AtomicU32; MAX_TASKS] = [const { AtomicU32::new(0) }; MAX_TASKS];
/// Per slot: the frame the slot's last parked Worker waits to be resumed at.
static PARKED: [AtomicU32; MAX_TASKS] = [const { AtomicU32::new(0) }; MAX_TASKS];
/// Per slot: moves on when the slot is handed to a new task; a Worker of an
/// older generation leaves when woken.
static GENERATION: [AtomicU32; MAX_TASKS] = [const { AtomicU32::new(0) }; MAX_TASKS];
/// Per slot: whether the host runs a Worker it started for that slot.
static HOSTED: [AtomicBool; MAX_TASKS] = [const { AtomicBool::new(false) }; MAX_TASKS];
/// Per slot: the space (its raw handle) whose program the slot's Worker
/// instantiated; 0 for none (WA2b, `program`).
static PROGRAM: [AtomicU64; MAX_TASKS] = [const { AtomicU64::new(0) }; MAX_TASKS];
/// The slot the Worker holding the CPU was started for; [`BOOT`] for the
/// Worker the host booted the kernel on. Each Worker puts its own back
/// when it wakes.
static HOME: AtomicUsize = AtomicUsize::new(BOOT);
/// [`HOME`] of the boot Worker, which no slot hosts.
const BOOT: usize = usize::MAX;
/// [`HOME`] while the deadline timer's Worker holds the CPU (`preempt`):
/// no slot's either, so no program's memory is reachable from it.
const TIMER: usize = usize::MAX - 1;

/// A frame's memory offset: a kernel frame is a Rust pointer (a stack
/// local, or the top of a heap-allocated kernel stack), below 4 GiB.
fn offset(base: u64) -> u32 {
    match u32::try_from(base) {
        Ok(offset) if offset != 0 => offset,
        _ => panic!("frame {base:#x} is not in the kernel's memory"),
    }
}

/// The scheduler picked `next`, the frame of task `target`, while this
/// Worker's task `me` saved its own at `base`: run `next`'s Worker, then
/// park this one until `base` is picked again. Called with the mask closed
/// and no lock held (the scheduler's gate has left the kernel).
pub(super) fn hand_over(me: usize, base: u64, target: usize, next: u64) {
    let mine = offset(base);
    super::stack::check_slot(me);
    let generation = slot_word(&GENERATION, me).load(Ordering::SeqCst);
    let home = HOME.load(Ordering::Relaxed);
    // Recorded before the wake: the woken Worker may hand the CPU straight
    // back, and must find this Worker parked at `base`.
    slot_word(&PARKED, me).store(mine, Ordering::SeqCst);
    // The buffer copies of this Worker's program meet the frames at its
    // handoffs (`ipc::shared::copies`): what they hold, its own writes and
    // the kernel's into them in this call, is the buffers' before another
    // Worker runs, and what others changed is in them once it runs again.
    // A thread of the same program runs on the same memory: its copies
    // stay where they are, and whichever of its threads next hands the
    // CPU to anything else pushes them (WA4b).
    let program = own_program();
    if let Some(space) = program.filter(|&space| program_of(target) != Some(space)) {
        crate::ipc::shared::sync_out(space);
    }
    // From `run` until `park` returns, another Worker holds the CPU: this
    // one touches nothing of the kernel's but atomics (the rule the timer's
    // Worker keeps too, `preempt`).
    run(target, next);
    park(me, mine, generation);
    HOME.store(home, Ordering::Relaxed);
    if let Some(space) = program {
        crate::ipc::shared::sync_in(space);
    }
}

/// Let `next`, task `target`'s frame, run: wake the Worker parked at it
/// (or, for a program the deadline timer took the CPU from that has not
/// noticed, let it go on in its code: `preempt`), or start one for a
/// context that never ran.
pub(super) fn run(target: usize, next: u64) {
    let frame = offset(next);
    if slot_word(&PARKED, target).load(Ordering::SeqCst) == frame {
        slot_word(&PARKED, target).store(0, Ordering::SeqCst);
        if !super::preempt::resume_in_code(target) {
            wake(target, frame);
        }
        return;
    }
    // SAFETY: the scheduler returns only frames in the saved layout: one a
    // gate saved on a parked Worker's stack, or one `exec` built at the top
    // of a kernel stack.
    let fresh = unsafe { frame_at(next).read() }.fresh != 0;
    if !fresh {
        panic!("task {target}'s frame {next:#x} is held by no Worker");
    }
    if HOME.load(Ordering::Relaxed) == target {
        // Starting it would end the Worker running now, mid-call: a fresh
        // frame for its own slot needs an in-place start (WA2b's exec).
        panic!("task {target}'s fresh frame {next:#x} is for the Worker running now");
    }
    if slot_word(&HOSTED, target).load(Ordering::SeqCst) {
        // Its slot's last task left a Worker parked: that one is done.
        retire(target);
    }
    slot_word(&HOSTED, target).store(true, Ordering::SeqCst);
    let generation = slot_word(&GENERATION, target).load(Ordering::SeqCst);
    slot_word(&TURN, target).store(frame, Ordering::SeqCst);
    host::start_thread(target, frame, generation);
}

/// Give the turn of `slot` to the Worker parked at `frame`.
fn wake(slot: usize, frame: u32) {
    let turn = slot_word(&TURN, slot);
    turn.store(frame, Ordering::SeqCst);
    host::notify(turn);
}

/// Sleep until `slot`'s turn names `frame`, then take it. A Worker whose
/// slot was handed to another task meanwhile leaves instead. The wait is
/// one host call: every Worker parked on the slot's word wakes at a
/// notify, and one woken for another frame, or a retired one whose stack
/// may belong to another task by now, must not run kernel code.
fn park(slot: usize, frame: u32, generation: u32) {
    host::take_turn(
        slot_word(&TURN, slot),
        frame,
        slot_word(&GENERATION, slot),
        generation,
    );
}

/// `slot` is handed to a new task: retire the Worker its last task left
/// parked, if the host runs one for it (never the Worker running now).
pub(super) fn retire(slot: usize) {
    let Some(hosted) = HOSTED.get(slot) else {
        return;
    };
    if HOME.load(Ordering::Relaxed) == slot {
        return;
    }
    if !hosted.swap(false, Ordering::SeqCst) {
        // No Worker, but perhaps a program shared for a thread that ended
        // before it first ran (WA4b): the host lets go of it now, rather
        // than hand it to this slot's next task. Its program word was set
        // at the spawn (`exec::adopt_thread`): cleared too, or the next
        // task's first tick would sync a dead program's copies.
        slot_word(&PROGRAM, slot).store(0, Ordering::SeqCst);
        host::end_thread(slot, false);
        return;
    }
    // Woken by the notify, the host sees the new generation and leaves the
    // wait: the Worker runs no kernel code, on a stack a new task may own
    // by now, and goes back to the host's pool.
    slot_word(&GENERATION, slot).fetch_add(1, Ordering::SeqCst);
    slot_word(&PARKED, slot).store(0, Ordering::SeqCst);
    slot_word(&PROGRAM, slot).store(0, Ordering::SeqCst);
    host::notify(slot_word(&TURN, slot));
    // A program taken off the CPU in its own code never comes back to a
    // wait to leave: the host ends its Worker.
    host::end_thread(slot, super::preempt::forget(slot));
}

/// The deadline timer took the CPU from task `slot`'s program, in its code,
/// at the user frame `base`: the scheduler's pick of `base` gives it back
/// (`run`).
pub(super) fn set_parked(slot: usize, base: u64) {
    slot_word(&PARKED, slot).store(offset(base), Ordering::SeqCst);
}

/// The Worker holding the CPU is now task `slot`'s (a program given the CPU
/// back in its code, `preempt`).
pub(super) fn set_home(slot: usize) {
    HOME.store(slot, Ordering::Relaxed);
}

/// The deadline timer's Worker holds the CPU, taken from a program in its
/// code (`preempt::take`): until it hands the CPU on, kernel code runs on
/// a Worker that hosts no slot, where no program's memory is reachable
/// (`own_program` is `None`; the copies' syncs pass it by).
pub(super) fn set_home_timer() {
    HOME.store(TIMER, Ordering::Relaxed);
}

/// The generation of `slot` now (`retire` moves it on).
pub(super) fn generation(slot: usize) -> u32 {
    slot_word(&GENERATION, slot).load(Ordering::SeqCst)
}

/// Whether `slot`'s generation is no longer `generation`.
pub(super) fn retired_since(slot: usize, generation: u32) -> bool {
    self::generation(slot) != generation
}

/// The per-slot turn and generation words, for the host's way into the
/// kernel (`preempt::tell_host`).
pub(super) fn turn_words() -> (&'static AtomicU32, &'static AtomicU32) {
    (&TURN[0], &GENERATION[0])
}

/// Whether the host still runs a Worker for `slot`, or records a program
/// on it: false once its task was reaped (`exec::reaped`).
#[cfg(lazyos_tests)]
pub(super) fn holds(slot: usize) -> bool {
    HOSTED
        .get(slot)
        .is_some_and(|word| word.load(Ordering::SeqCst))
        || PROGRAM
            .get(slot)
            .is_some_and(|word| word.load(Ordering::SeqCst) != 0)
}

/// The space whose program the Worker of `slot` runs, if it runs one.
pub(super) fn program_of(slot: usize) -> Option<AddressSpace> {
    let raw = PROGRAM.get(slot)?.load(Ordering::SeqCst);
    (raw != 0).then(|| AddressSpace::from_raw(raw))
}

/// The space whose program runs on the Worker holding the CPU, if one does.
pub(super) fn own_program() -> Option<AddressSpace> {
    let home = HOME.load(Ordering::Relaxed);
    let raw = PROGRAM.get(home)?.load(Ordering::SeqCst);
    (raw != 0).then(|| AddressSpace::from_raw(raw))
}

/// The slot the Worker holding the CPU was started for; `None` on the boot
/// Worker and the deadline timer's.
pub(super) fn home() -> Option<usize> {
    let home = HOME.load(Ordering::Relaxed);
    (home != BOOT && home != TIMER).then_some(home)
}

/// Record that the Worker of `slot` runs the program of `space` (0 when
/// it ended): set by that Worker holding the CPU, or by its creator before
/// it first runs (`exec::adopt_thread`).
pub(super) fn set_program(slot: usize, space: AddressSpace) {
    slot_word(&PROGRAM, slot).store(space.raw(), Ordering::SeqCst);
}

/// `words[slot]`; a slot past the table is a scheduler bug.
fn slot_word<T>(words: &'static [T; MAX_TASKS], slot: usize) -> &'static T {
    match words.get(slot) {
        Some(word) => word,
        None => panic!("task slot {slot} out of range"),
    }
}

/// A Worker the host started for `slot`, entering the kernel: wait for the
/// turn of the context at `frame` (`exec::new_kernel_context`'s), then run
/// it with the mask closed, as a fresh context starts on a CPU.
#[no_mangle]
pub extern "C" fn lazyos_thread(slot: u32, frame: u32, generation: u32) {
    let slot = slot as usize;
    park(slot, frame, generation);
    HOME.store(slot, Ordering::Relaxed);
    let base = u64::from(frame);
    // SAFETY: `run` started this Worker for the fresh frame at `base`, which
    // the scheduler picked: a frame in the saved layout at the top of a
    // kernel stack, which nothing else touches while this Worker holds the
    // CPU.
    let saved: Frame = unsafe {
        let at = frame_at(base);
        (*at).fresh = 0;
        at.read()
    };
    if saved.user != 0 {
        // A program's first context (`exec::new_context`): instantiate it
        // on this Worker and call `_start` (WA2b), or a WASI program's
        // thread (`exec::new_thread_context`, its start block in the stack
        // word: WA4b); never returns.
        super::program::start(slot, generation, saved.ctx.sp());
    }
    super::irq::disable();
    // A fresh context is in no syscall (the word is the Worker's own).
    super::trap::syscall::set_current(0);
    let pc = match usize::try_from(saved.ctx.pc()) {
        Ok(pc) if pc != 0 => pc,
        _ => panic!(
            "task {slot}'s fresh frame has no entry ({:#x})",
            saved.ctx.pc()
        ),
    };
    // SAFETY: a kernel context's pc is the `extern "C" fn() -> !` it enters
    // (`exec::new_kernel_context`'s callers: a kernel thread or the idle
    // loop), stored as its function-table index, nonzero and whole as
    // checked above; an index outside the table traps at the call rather
    // than running anything.
    let entry: extern "C" fn() -> ! = unsafe { core::mem::transmute::<usize, _>(pc) };
    entry()
}
