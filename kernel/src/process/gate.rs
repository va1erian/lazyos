//! The `int 0x80` syscall gate: register save stub, dispatch table and the
//! test-harness entry (split out of `process/mod.rs`, issue #194).
//!
//! Each numbered syscall documents its own ABI where its handler lives; this
//! file is only the routing table.

use core::arch::global_asm;
use core::sync::atomic::{AtomicU64, Ordering};
use x86_64::structures::idt::HandlerFunc;

use super::{
    argstore::sys_args, exit, fsops, spawnv::sys_spawnv, sys_clock, sys_creds, sys_quota,
    sys_read_char, sys_read_file, sys_sbrk, sys_tasks, sys_wait, sys_write,
};
use crate::task;

/// Saved general-purpose registers, laid out to match the syscall stub's pushes.
#[repr(C)]
struct Regs {
    rax: u64,
    r10: u64,
    r9: u64,
    r8: u64,
    rdx: u64,
    rsi: u64,
    rdi: u64,
}

// Frame layout, `cld` and switch-order contract: docs/architecture/tasks.md,
// "Entry stub contract".
// Syscall entry stub: save argument registers, dispatch, restore, iretq. An
// interrupt gate keeps the caller's direction flag, so it is cleared before
// any Rust runs (issue #405; `task::switch` has the full story).
// `%gs` is swapped on a ring-3 `CS` at both ends (`arch::gsgate`).
global_asm!(concat!(
    r#"
    .global syscall_isr
    syscall_isr:
"#,
    crate::gs_entry_swap_on_user_cs!(),
    r#"
        push rdi
        push rsi
        push rdx
        push r8
        push r9
        push r10
        push rax
        cld                         /* see task::switch: DF may be set */
        mov rdi, rsp
        call syscall_dispatch
        pop rax
        pop r10
        pop r9
        pop r8
        pop rdx
        pop rsi
        pop rdi
"#,
    crate::gs_exit_swap_on_user_cs!(),
    r#"
        iretq
    "#
));

extern "C" {
    fn syscall_isr();
}

/// The handler to install at vector `0x80` (DPL 3).
pub fn syscall_gate() -> HandlerFunc {
    // Safety: `syscall_isr` is a naked ISR with a compatible (no ABI) signature.
    unsafe { core::mem::transmute::<*const (), HandlerFunc>(syscall_isr as *const ()) }
}

/// Bit set in [`LAST_SYSCALL`] for a native (`int 0x80`) syscall.
pub const NATIVE_SYSCALL: u64 = 1 << 63;

/// The syscall most recently entered (native ones tagged [`NATIVE_SYSCALL`]),
/// for latency reports such as `PS2:GAP` (`latency::irqoff` charges each
/// interrupts-off stretch to its syscall precisely).
pub static LAST_SYSCALL: AtomicU64 = AtomicU64::new(0);

#[no_mangle]
extern "C" fn syscall_dispatch(regs: *mut Regs) {
    // The interrupted RIP and `CS`, past the seven saved registers: an
    // `int 0x80` from ring 3 takes the entry lock (`sync::entry`).
    // SAFETY: the stub's pushes sit right below the CPU's interrupt frame.
    let (rip, cs) = unsafe {
        let frame = regs as *const u64;
        (
            core::ptr::read_volatile(frame.add(7)),
            core::ptr::read_volatile(frame.add(8)),
        )
    };
    crate::sync::entry::enter(cs, rip);
    // Safety: the stub passes a valid pointer to saved registers.
    let regs = unsafe { &mut *regs };
    #[cfg(lazyos_tests)]
    task::harness::note_entry_flags();
    // From here interrupts-off time is charged to this syscall, and long
    // work (the reclaim below included) may open interrupt windows.
    let probe = super::linux::slow::begin();
    let nr = regs.rax;
    crate::latency::irqoff::enter_native(regs.rax);
    // Reclaim slots the scheduler flagged (issue #133): on a syscall entry the
    // current task holds no heap lock, so dropping dead tasks is safe.
    task::reclaim_pending();
    // Post interrupt notifications for claimed device lines and expire ack
    // deadlines (issue #240): the ISR only records the interrupt, so this is
    // the task-context half. Free when nothing is pending.
    crate::dev::intx::service();
    crate::latency::window::poll_point();
    LAST_SYSCALL.store(NATIVE_SYSCALL | regs.rax, Ordering::Relaxed);
    crate::perf::syscall_entry(NATIVE_SYSCALL | regs.rax);
    if regs.rax == 0 {
        exit(regs.rdi as u32);
    }
    regs.rax = match regs.rax {
        1 => sys_write(regs.rdi, regs.rsi),
        2 => sys_read_char(),
        3 => sys_read_file(regs.rdi, regs.rsi, regs.rdx),
        4 => sys_sbrk(regs.rdi),
        // 5: the native Messenger surface (issue #69): `rdi` is the op code,
        // `rsi` points at a `MsgArgs` block and `rdx` at a `MsgResult` block.
        5 => crate::ipc::syscalls::dispatch(regs.rdi, regs.rsi, regs.rdx),
        // 6..9: the service supervision surface (issue #93). 6 was the
        // command-line `spawn`, retired for `spawnv` (31, fs F3): it falls
        // through to the unknown-syscall failure.
        7 => sys_wait(regs.rdi),
        8 => sys_clock(),
        // 9: `args(buf, len, which)`, the caller's argv/envp block.
        9 => sys_args(regs.rdi, regs.rsi, regs.rdx),
        // 10: the credential gate (issue #101), see the module docs.
        10 => sys_creds(regs.rdi, regs.rsi, regs.rdx),
        // 11: per-uid quota introspection (issue #103), read-only.
        11 => sys_quota(regs.rdi),
        // 12: the display device grant (issue #113), see the module docs.
        12 => crate::display::dispatch(regs.rdi, regs.rsi, regs.rdx),
        // 13: scheduler task-list introspection (MCP debug bridge Phase 2),
        // read-only.
        13 => sys_tasks(regs.rdi),
        // 14: the system-stats snapshot (issue #144), read-only and available
        // to every task; see `crate::sysinfo` and the module docs.
        14 => crate::sysinfo::dispatch(regs.rdi, regs.rsi, regs.rdx),
        // 15..22: the shell's filesystem calls, `power`, and `fsync` (issue
        // #6, #260).
        15..=22 => fsops::dispatch(regs.rax, regs.rdi, regs.rsi, regs.rdx),
        // 23: the device syscall (issue #240): userspace drivers claim a device
        // and reach its BARs, ports, config space and interrupt through a
        // `Device` handle; see `crate::dev::syscall`.
        23 => crate::dev::syscall::dispatch(regs.rdi, regs.rsi, regs.rdx, regs.r10, regs.r8),
        // 24: the native wall clock (issue #369), see `super::wallsys`.
        24 => super::wallsys::dispatch(regs.rdi, regs.rsi),
        // 25: the raw input event bus (`docs/input-plan.md`), `inputd` only.
        25 => crate::input::rawsys::dispatch(regs.rdi, regs.rsi, regs.rdx),
        // 26: random bytes from the kernel CSPRNG (docs/networking-plan.md N2),
        // open to every task; see `super::randsys`.
        26 => super::randsys::dispatch(regs.rdi, regs.rsi),
        // 27: the `AF_INET` pump, `netd` only (docs/networking-plan.md N5);
        // see `super::inetsys`.
        27 => super::inetsys::dispatch(regs.rdi, regs.rsi, regs.rdx, regs.r10),
        // 28: `append_file` (the application installer writes files larger
        // than one `write_file`), served with the other path calls.
        28 => fsops::dispatch(regs.rax, regs.rdi, regs.rsi, regs.rdx),
        // 29: `kill(slot, sig)`, a supervisor ending one task it started
        // (`init` stops an app the package manager is removing).
        29 => super::killsys::dispatch(regs.rdi, regs.rsi),
        // 30: `read_at`, a bounded read at an offset, so a reader of a big
        // file (the package installer) never makes the kernel hold all of it.
        30 => fsops::dispatch(regs.rax, regs.rdi, regs.rsi, regs.rdx),
        // 31: `spawnv(req)`, the argv-vector spawn (fs F3), see
        // `super::spawnv`.
        31 => sys_spawnv(regs.rdi),
        // 32: `chmod(path, mode)` (fs F3), served with the other path calls;
        // the package manager marks an app's `bin/` files executable.
        32 => fsops::dispatch(regs.rax, regs.rdi, regs.rsi, regs.rdx),
        // 33: the storage surface: a user-space block provider (`usbd`)
        // serving a disk, and `init`'s late home mount; see
        // `crate::block::provider::sys`.
        33 => {
            crate::block::provider::sys::dispatch(regs.rdi, regs.rsi, regs.rdx, regs.r10, regs.r8)
        }
        // 34: the monotonic nanosecond clock and sleep (P2.4), open to every
        // task; see `super::timesys`.
        34 => super::timesys::dispatch(regs.rdi, regs.rsi),
        // 35: user-space filesystems: a daemon mounted at `/mnt/<name>`
        // serving the VFS (docs/smb-plan.md F1); see `crate::fs::fuse::sys`.
        35 => crate::fs::fuse::sys::dispatch(regs.rdi, regs.rsi, regs.rdx, regs.r10, regs.r8),
        _ => u64::MAX,
    };
    // A default-fatal signal (a supervisor's `SIGTERM`) that arrived while the
    // task was blocked in this call ends it here, on its way back to user
    // mode, instead of waiting for a tick to catch it there.
    // No mount table is held here: a provider volume's due commit (#940),
    // before signals, so one that arrived meanwhile is acted on now.
    crate::fs::flusher::deferred_service();
    // Interrupt work latched in this call's windows (device lines, i8042
    // bytes, deadlines that came due) runs now, not at the next tick; before
    // signals, so a timer signal it posts is delivered on this return.
    task::irqwork::at_syscall_exit();
    task::signal::deliver_native();
    crate::latency::irqoff::exit();
    crate::perf::syscall_exit();
    super::linux::slow::end(probe, "native", nr, [regs.rdi, regs.rsi, regs.rdx]);
    // A task this call woke may outrank the caller (P1.1): run it now.
    task::syscall_return_point();
    crate::sync::entry::leave(cs);
}

/// Test-harness entry into the native syscall surface (issue #62 pattern):
/// drive one syscall exactly as the `int 0x80` gate would, without the ring
/// transition. Compiled only for the in-kernel suite.
#[cfg(lazyos_tests)]
pub fn dispatch_for_test(nr: u64, a1: u64, a2: u64, a3: u64) -> u64 {
    match nr {
        1 => sys_write(a1, a2),
        // Only safe to call when the task's stdin is redirected (a terminal
        // stdin would park on the key queue, which the harness never feeds).
        2 => sys_read_char(),
        3 => sys_read_file(a1, a2, a3),
        4 => sys_sbrk(a1),
        5 => crate::ipc::syscalls::dispatch(a1, a2, a3),
        7 => sys_wait(a1),
        8 => sys_clock(),
        9 => sys_args(a1, a2, a3),
        10 => sys_creds(a1, a2, a3),
        11 => sys_quota(a1),
        12 => crate::display::dispatch(a1, a2, a3),
        13 => sys_tasks(a1),
        14 => crate::sysinfo::dispatch(a1, a2, a3),
        15..=22 => fsops::dispatch(nr, a1, a2, a3),
        23 => crate::dev::syscall::dispatch(a1, a2, a3, 0, 0),
        24 => super::wallsys::dispatch(a1, a2),
        25 => crate::input::rawsys::dispatch(a1, a2, a3),
        26 => super::randsys::dispatch(a1, a2),
        27 => super::inetsys::dispatch(a1, a2, a3, 0),
        28 | 30 | 32 => fsops::dispatch(nr, a1, a2, a3),
        29 => super::killsys::dispatch(a1, a2),
        31 => sys_spawnv(a1),
        33 => crate::block::provider::sys::dispatch(a1, a2, a3, 0, 0),
        34 => super::timesys::dispatch(a1, a2),
        35 => crate::fs::fuse::sys::dispatch(a1, a2, a3, 0, 0),
        _ => u64::MAX,
    }
}
