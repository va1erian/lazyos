//! A program on its task's Worker (stage WA2b, docs/arch-abstraction-plan.md
//! 5.2): the kernel instance starts first ([`super::threads`]), then, for a
//! task whose first context is a user one, the host instantiates the
//! program's module on the same Worker with its one import,
//! `lazyos.syscall`, which calls this instance's [`syscall`] export, and
//! calls `_start`. A syscall is that export, called by the program on its
//! own thread, the kernel running on the task's kernel stack as on x86-64;
//! the host's part is only the wait for the CPU when the deadline timer
//! took it (`preempt`, `tools/wasm/host/enter.mjs`), before any kernel
//! frame is pushed. The task is the kernel's `task::current()`, never a
//! value the program passed: the kernel-stamped identity rule holds with no
//! privilege ring.
//!
//! The convention (frozen in `libs/lazyos-sys/abi/syscalls.abi`, `cpu
//! wasm32`): the number and six argument words are the call's `i64`
//! parameters, the result its `i64` return, a value or a negative errno;
//! nothing else is clobbered, since a call has no registers.

use super::exec::FRAME_BYTES;
use super::trap::{frame_at, Frame, TrapFrame, UserContext};
use crate::platform::host::{self, Ran};
use crate::task::MAX_TASKS;
use core::sync::atomic::{AtomicBool, Ordering};
use tracefmt::Channel;

/// Per slot: whether the slot's program is inside the gate now. A trap the
/// host reports while it is set was the kernel's, mid-call, with whatever
/// it held: that stops the kernel, as a fault in kernel mode does.
static IN_GATE: [AtomicBool; MAX_TASKS] = [const { AtomicBool::new(false) }; MAX_TASKS];

/// The place a syscall frame records for its return to the program. A
/// program's place cannot be moved (WebAssembly has no program counter to
/// set), so this is a marker: one less is a restart, which the gate runs
/// again ([`UserContext::restart_syscall`]); anything else is a return to
/// another place (a signal handler, a new image), which this backend does
/// not do yet: the task ends as the signal's default would end it.
const RESUME: u64 = 0xffff_ffff_0000_0001;

/// How a program that could not go on ends: killed by `SIGSYS` (the module
/// did not instantiate, or it asked for a return the gate cannot make) or
/// `SIGILL` (it trapped), `128 + signal` as x86-64's faults
/// (`signal::terminate_current`), so `wait4` sees it signalled.
const REFUSED: u64 = 128 + 31;
const TRAPPED: u64 = 128 + 4;
/// A program whose own `memory.grow` the quota refused ends killed by
/// `SIGKILL`, as the kernel ends a task out of memory.
const OVER_QUOTA: u64 = 128 + 9;

/// Run the program of the current task on this Worker, the Worker its slot
/// was started for, holding the CPU at the task's fresh user context: the
/// program's `_start` for the first task of its space, or, for a thread of
/// a WASI program (stage WA4b), `wasi_thread_start(tid, arg)` on the same
/// memory, `arg` being the start block its context carries
/// (`process::linux::wasi::thread`).
pub(super) fn start(slot: usize, generation: u32, arg: u64) -> ! {
    // In no call. The mask opens now, as user mode's does, before anything
    // is held on this stack: a tick due is taken here.
    super::trap::syscall::set_current(0);
    super::irq::enable();
    // The deadline timer, before the first program runs its code.
    super::preempt::start_timer();
    // The scheduler activated the task's space before it handed over.
    let space = super::aspace::loaded();
    // A program that ended inside a call (`exit`, a kill) left its slot's
    // flag set: this one is in no call yet.
    slot_flag(slot).store(false, Ordering::SeqCst);
    // Where the host's way into the kernel finds the words it waits on.
    super::preempt::tell_host();
    // A fork child finds no program to start: forks are not part of this
    // backend.
    let (ran, thread) = match super::aspace::start_program(space) {
        Some((module, program)) => (run_first(slot, space, module, program), false),
        None if super::aspace::program_threads(space) => (run_thread(slot, space, arg), true),
        None => {
            crate::trace::fail!(
                Channel::Proc,
                "WASM",
                "task={slot} has no program to start (a fork)"
            );
            end(REFUSED);
        }
    };
    super::preempt::entered(slot, generation);
    super::irq::disable();
    if slot_flag(slot).load(Ordering::SeqCst) {
        panic!("the kernel trapped inside a syscall of task {slot}");
    }
    // What its buffer copies hold is the buffers' bytes now: they are
    // dropped with its memory (`ipc::shared::copies`).
    crate::ipc::shared::sync_out(space);
    // What it grew by itself since its last call is charged (it stays
    // charged until its space is freed), then the host lets its memory go
    // (the memory itself goes with the program's last Worker).
    let settled = super::aspace::settle_program(space);
    super::threads::set_program(slot, crate::mem::AddressSpace::NONE);
    host::drop_program();
    if !settled {
        over_quota(slot);
    }
    match ran {
        // A thread that returns ends alone.
        Ran::Returned if thread => {
            crate::task::finish_current(0);
            crate::task::exit_cpu()
        }
        // `_start` returned: the program ends, every thread of it.
        Ran::Returned => {
            let _ = crate::task::exit_thread_group(0);
            crate::task::exit_cpu()
        }
        // A module that did not compile or link (the first task's compile
        // is in `start_program`), or a thread whose program was gone.
        Ran::Refused => {
            crate::trace::fail!(
                Channel::Proc,
                "WASM",
                "task={slot} program did not compile or link"
            );
            end(REFUSED)
        }
        // A trap in any thread ends the whole program, as in wasi-threads.
        Ran::Trapped => {
            crate::trace::fail!(Channel::Proc, "WASM", "task={slot} program trapped");
            end(TRAPPED)
        }
    }
}

/// Load, compile and run the program's module, its first task: `_start`.
fn run_first(
    slot: usize,
    space: crate::mem::AddressSpace,
    module: alloc::sync::Arc<alloc::vec::Vec<u8>>,
    program: wasmprog::Program,
) -> Ran {
    // The host copies the bytes (and makes a WASI program's memory); it
    // compiles them in `start_program`, below, once the program counts as
    // in its code: a compile is host work on up to 32 MiB that the
    // deadline timer can take the CPU across, which it cannot while the
    // kernel holds it. (Node compiles a 24 MB module in about 7 ms, V8
    // compiling lazily; an eager engine takes longer.)
    let loaded = host::load_program(&module, program);
    // The host holds its own copy. Nothing on this stack may own memory
    // while the program runs: a program that ends inside a call never
    // returns here, and its Worker is ended without unwinding.
    drop(module);
    if !loaded {
        crate::trace::fail!(Channel::Proc, "WASM", "task={slot} module was not loaded");
        end(REFUSED);
    }
    // The threads it starts run the module the host compiled for it, on
    // its memory (`host::share_program`).
    super::threads::set_program(slot, space);
    // In its code (its compile first) the deadline timer may take the CPU
    // from it; back from it (an end, a trap, a module that did not compile
    // or link) the host waits until it holds the CPU again.
    super::preempt::to_user(slot);
    host::start_program()
}

/// Run a thread of the program on `space`: the module its creator's Worker
/// shared, on the same memory, from `wasi_thread_start(slot, arg)`.
fn run_thread(slot: usize, space: crate::mem::AddressSpace, arg: u64) -> Ran {
    let (Ok(tid), Ok(arg)) = (u32::try_from(slot), u32::try_from(arg)) else {
        end(REFUSED);
    };
    super::threads::set_program(slot, space);
    super::preempt::to_user(slot);
    host::start_thread_program(tid, arg)
}

/// End the current task's process, killed with `status` (`128 + signal`),
/// as a fault in user mode does on x86-64; never returns.
fn end(status: u64) -> ! {
    // Into the kernel's exit path with the mask closed, as a syscall's.
    super::irq::disable();
    crate::task::signal::terminate_current(status);
    crate::task::exit_cpu()
}

/// End the program on `slot`, whose own growth the quota refused.
fn over_quota(slot: usize) -> ! {
    crate::trace::fail!(
        Channel::Proc,
        "WASM",
        "task={slot} grew its memory past its quota"
    );
    end(OVER_QUOTA)
}

/// `IN_GATE[slot]`.
fn slot_flag(slot: usize) -> &'static AtomicBool {
    match IN_GATE.get(slot) {
        Some(flag) => flag,
        None => panic!("task slot {slot} out of range"),
    }
}

/// The gate a program calls: native syscall `nr` with six argument words.
///
/// A trap under this export (the probe's overflow, or the kernel's own)
/// skips its epilogue, so the shadow stack's `__stack_pointer` stays
/// lowered by this frame's bytes when `start` goes on: harmless, as all
/// `start` does then is end the task (or stop the kernel), a short path
/// that only has those bytes less of its kernel stack, freed with it.
#[no_mangle]
pub extern "C" fn syscall(nr: u64, a1: u64, a2: u64, a3: u64, a4: u64, a5: u64, a6: u64) -> u64 {
    call(Gate::Native, nr, [a1, a2, a3, a4, a5, a6])
}

/// Which personality a call is of: the native gate (`syscall`), or a WASI
/// function (`super::wasi`), whose `nr` is its index in `wasiabi::FUNCS`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Gate {
    Native,
    Wasi,
}

/// One call of a program into the kernel, by either gate: the same entry,
/// frame, restart and return for both.
pub(super) fn call(gate: Gate, nr: u64, args: [u64; 6]) -> u64 {
    // This Worker's task, from the host, which let the program in only
    // once the Worker holds the CPU (`preempt`, `enter.mjs`).
    let Some((slot, generation)) = host::self_task() else {
        panic!("a syscall on a Worker that runs no task");
    };
    // Machine stack for the kernel's deepest path, before anything is
    // touched: an overflow here is the program's trap (`probe.rs`).
    super::probe::reserve();
    super::preempt::entered(slot, generation);
    let flag = slot_flag(slot);
    // Clear at every entry (a program's start clears it, a call clears it
    // on its way out): set means a call never came back, its exception
    // caught by the program, with the kernel stopped mid-call. Stop.
    if flag.swap(true, Ordering::SeqCst) {
        panic!("task {slot} re-entered the gate after a call that never returned");
    }
    // Into the kernel with the mask closed, as x86-64's gate.
    super::irq::disable();
    let top = super::exec::kernel_stack();
    super::stack::check(top);
    // The memory the program grew by itself (`memory.grow`) since its last
    // call is charged before the call runs.
    if !super::aspace::settle_program(super::aspace::loaded()) {
        flag.store(false, Ordering::SeqCst);
        over_quota(slot);
    }
    // Its buffer copies stay as they are: they become the buffers' bytes
    // only if this Worker gives the CPU away (`ipc::shared::copies`).
    let space = super::aspace::loaded();
    let base = top - FRAME_BYTES;
    let mut ctx = UserContext::call(RESUME, nr, args);
    let ret = loop {
        let frame = Frame {
            ctx,
            user: 1,
            error: 0,
            fresh: 0,
        };
        // SAFETY: `top` is the running task's kernel stack (the scheduler
        // set it), whose top `FRAME_BYTES` hold its frame and nothing else:
        // the Worker's own stack starts below them (`lazyos_thread`).
        unsafe { frame_at(base).write(frame) };
        super::trap::syscall::set_current(top);
        // SAFETY: the frame was written just above and stays live, at the
        // top of the task's own kernel stack, for the whole call.
        let saved = unsafe { TrapFrame::saved(base) };
        match gate {
            Gate::Native => super::gates::wasm_syscall_gate(saved),
            Gate::Wasi => super::gates::wasm_wasi_gate(saved),
        }
        // SAFETY: as above: the gate leaves the frame where it found it.
        let back = unsafe { frame_at(base).read() }.ctx;
        match back.pc() {
            RESUME => break back.ret(),
            pc if pc == RESUME - 1 => {
                // A restart: the same call again, its words as the kernel
                // left them. The mask opens between the two as a CPU's
                // does on its way back to user mode (a due tick is taken).
                ctx = back;
                ctx.set_pc(RESUME);
                super::irq::enable();
                super::irq::disable();
            }
            _ => {
                crate::trace::fail!(
                    Channel::Proc,
                    "WASM",
                    "task={slot} cannot resume at another place"
                );
                flag.store(false, Ordering::SeqCst);
                super::trap::syscall::set_current(0);
                end(REFUSED);
            }
        }
    };
    super::trap::syscall::set_current(0);
    super::stack::check(top);
    // Back to the program: the mask opens, and a tick that came due is
    // taken now, as a CPU takes it on its way back to user mode. Still in
    // the gate: a trap in that tick is the kernel's.
    super::irq::enable();
    // A copy made in this call is filled: the last step before its code
    // runs, after any tick just taken, with the mask closed (the copies
    // hold the buffer registry's lock, and a tick taken under it would
    // hand the CPU to a Worker that wants it). The mask then opens without
    // delivering: a tick due meanwhile waits for the next call, as one due
    // while the program runs does.
    super::irq::disable();
    crate::ipc::shared::sync_in(space);
    super::irq::reopen();
    flag.store(false, Ordering::SeqCst);
    super::preempt::to_user(slot);
    ret
}

/// Write a user frame at `base` for a program taken off the CPU in its
/// code (`preempt`): user mode, at the gate's return place.
pub(super) fn write_user_frame(base: u64) {
    let frame = Frame {
        ctx: UserContext::call(RESUME, 0, [0; 6]),
        user: 1,
        error: 0,
        fresh: 0,
    };
    // SAFETY: `base` is the frame slot at the top of the program's kernel
    // stack, which its calls use and nothing touches while it runs its
    // code (`syscall`).
    unsafe { frame_at(base).write(frame) };
}
