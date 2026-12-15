//! The spike's kernel module: one copy of this code is instantiated in every
//! task's Worker, all on the same shared linear memory.
//!
//! It models only what the plan's execution model has to prove
//! (`docs/arch-abstraction-plan.md`, section 5.2): a syscall is a direct call
//! from the program module, the calling Worker is a CPU under the entry lock,
//! blocking sleeps in `memory.atomic.wait`, user memory is reached by copy
//! only, and a kill never interrupts kernel code.

#![no_std]
#![feature(thread_local)]
#![feature(stdarch_wasm_atomic_wait)]

mod sys;
mod task;

use core::arch::wasm32::{memory_atomic_notify, memory_atomic_wait32};
use core::cell::Cell;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering::*};

pub const MAX_TASKS: usize = 1024;
/// A syscall that found its range outside the program's memory.
pub const EFAULT: i64 = -14;
/// A blocked call that was woken because its task is being killed.
pub const EINTR: i64 = -4;
pub const EINVAL: i64 = -22;

/// The task this instance belongs to. Thread-local storage is per instance
/// (`__tls_base` is a WebAssembly global, which instances do not share), and
/// it lives in kernel memory, which the program module does not import: the
/// program can neither read nor forge its identity.
#[thread_local]
static TASK: Cell<u32> = Cell::new(u32::MAX);

/// The kernel entry lock: 0 free, 1 held, 2 held with a sleeper.
static ENTRY: AtomicU32 = AtomicU32::new(0);
/// Syscalls completed, for the host to see progress.
pub static SYSCALLS: AtomicU64 = AtomicU64::new(0);

/// Kernel memory the host handed over at boot: scratch for copies, one
/// surface and one framebuffer.
pub static SCRATCH: AtomicU32 = AtomicU32::new(0);
pub static SURFACE: AtomicU32 = AtomicU32::new(0);
pub static FRAMEBUFFER: AtomicU32 = AtomicU32::new(0);
pub static REGION_LEN: AtomicU32 = AtomicU32::new(0);

#[link(wasm_import_module = "host")]
extern "C" {
    /// Copy from this task's program memory into kernel memory (the
    /// two-memory helper module; traps if the source range is out of bounds).
    pub fn copy_in(kernel_dst: u32, user_src: u32, len: u32);
    pub fn copy_out(user_dst: u32, kernel_src: u32, len: u32);
    /// The same two copies done by JavaScript, for comparison.
    pub fn copy_in_js(kernel_dst: u32, user_src: u32, len: u32);
    pub fn copy_out_js(user_dst: u32, kernel_src: u32, len: u32);
    /// Size of this task's program memory in bytes.
    pub fn user_len() -> u32;
    /// Ask the page to terminate a task's Worker (asynchronous).
    pub fn terminate(task: u32);
    /// Leave this Worker for good; unwinds through the program.
    pub fn exit_now() -> !;
}

pub fn lock() {
    if ENTRY.compare_exchange(0, 1, Acquire, Relaxed).is_ok() {
        return;
    }
    for _ in 0..64 {
        if ENTRY.load(Relaxed) == 0 && ENTRY.compare_exchange(0, 1, Acquire, Relaxed).is_ok() {
            return;
        }
        core::hint::spin_loop();
    }
    // From here on take it only as "held with a sleeper": another task may
    // be asleep behind us, and a holder that leaves 1 would never wake it.
    while ENTRY.swap(2, Acquire) != 0 {
        // SAFETY: `ENTRY` is a live static in the shared kernel memory.
        unsafe { memory_atomic_wait32(ENTRY.as_ptr().cast(), 2, -1) };
    }
}

pub fn unlock() {
    if ENTRY.swap(0, Release) == 2 {
        // SAFETY: as in `lock`.
        unsafe { memory_atomic_notify(ENTRY.as_ptr().cast(), 1) };
    }
}

pub fn current() -> usize {
    TASK.get() as usize
}

/// Called once by the host before any Worker starts.
#[no_mangle]
pub extern "C" fn k_boot(scratch: u32, surface: u32, framebuffer: u32, len: u32) {
    SCRATCH.store(scratch, Relaxed);
    SURFACE.store(surface, Relaxed);
    FRAMEBUFFER.store(framebuffer, Relaxed);
    REGION_LEN.store(len, Relaxed);
}

/// Called by each Worker's host code after it has set this instance's stack
/// and thread-local block, before the program runs.
#[no_mangle]
pub extern "C" fn k_cpu_init(task: u32) -> i32 {
    if task as usize >= MAX_TASKS {
        return -1;
    }
    TASK.set(task);
    task::born(task as usize);
    0
}

/// The syscall gate: the program module imports this export directly.
#[no_mangle]
pub extern "C" fn syscall(nr: u32, a1: u64, a2: u64, a3: u64) -> i64 {
    let me = current();
    task::enter(me);
    let ret = if nr == sys::NOP_NOLOCK {
        0
    } else {
        lock();
        let ret = sys::dispatch(me, nr, a1, a2, a3);
        SYSCALLS.fetch_add(1, Relaxed);
        unlock();
        ret
    };
    task::leave(me);
    ret
}

/// The program trapped or returned: its Worker's host code reports it here.
#[no_mangle]
pub extern "C" fn k_exit() {
    let me = current();
    // Through the gate like a syscall: a task that was killed in its program
    // has been reaped already and parks here instead.
    task::enter(me);
    lock();
    task::reap(me);
    unlock();
}

/// Whether this instance's task is inside a syscall. The host asks before
/// `k_exit` after a trap: a trap raised in the kernel left its locks held.
#[no_mangle]
pub extern "C" fn k_in_kernel() -> i32 {
    task::in_kernel(current()) as i32
}

/// Host-side observers (they read kernel memory through these addresses).
#[no_mangle]
pub extern "C" fn k_addr(what: u32) -> u32 {
    match what {
        0 => SYSCALLS.as_ptr() as u32,
        1 => task::state_addr(),
        2 => task::REAPED.as_ptr() as u32,
        3 => task::count_addr(),
        _ => 0,
    }
}

/// Test hook: mark a task killed without terminating its Worker, to observe
/// that its next syscall parks at the gate.
#[no_mangle]
pub extern "C" fn k_force_killed(task: u32) -> i32 {
    task::force_killed(task as usize) as i32
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    core::arch::wasm32::unreachable()
}
