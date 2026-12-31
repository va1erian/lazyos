//! The native syscall surface: its dispatch table and the work around
//! each call (split out of `process/mod.rs`, issue #194). The gate itself
//! (the register-save stub and the entry lock) is the CPU's
//! (`arch::trap::syscall_gate`), which calls [`dispatch`] with its frame.
//!
//! Each numbered syscall documents its own ABI where its handler lives; this
//! file is only the routing table.

use core::sync::atomic::{AtomicU64, Ordering};

use super::{
    argstore::sys_args, exit, fsops, spawnv::sys_spawnv, sys_clock, sys_creds, sys_quota,
    sys_read_char, sys_read_file, sys_sbrk, sys_tasks, sys_wait, sys_write,
};
use crate::arch::trap::TrapFrame;
use crate::task;

/// Bit set in [`LAST_SYSCALL`] for a native (`int 0x80`) syscall.
pub const NATIVE_SYSCALL: u64 = 1 << 63;

/// The syscall most recently entered (native ones tagged [`NATIVE_SYSCALL`]),
/// for latency reports such as `PS2:GAP` (`latency::irqoff` charges each
/// interrupts-off stretch to its syscall precisely).
pub static LAST_SYSCALL: AtomicU64 = AtomicU64::new(0);

/// One native syscall, from the gate (`arch::trap`), which holds the entry
/// lock around it: the entry work, the call, and the return work (signals,
/// deferred interrupt work, a preempting wake).
pub(crate) fn dispatch(frame: &TrapFrame) {
    #[cfg(lazyos_tests)]
    task::harness::note_entry_flags();
    // From here interrupts-off time is charged to this syscall, and long
    // work (the reclaim below included) may open interrupt windows.
    let probe = super::linux::slow::begin();
    let nr = frame.syscall_nr();
    crate::latency::irqoff::enter_native(nr);
    // Reclaim slots the scheduler flagged (issue #133): on a syscall entry the
    // current task holds no heap lock, so dropping dead tasks is safe.
    task::reclaim_pending();
    // Post interrupt notifications for claimed device lines and expire ack
    // deadlines (issue #240): the ISR only records the interrupt, so this is
    // the task-context half. Free when nothing is pending.
    crate::dev::intx::service();
    crate::latency::window::poll_point();
    LAST_SYSCALL.store(NATIVE_SYSCALL | nr, Ordering::Relaxed);
    crate::perf::syscall_entry(NATIVE_SYSCALL | nr);
    // A fatal signal or a stop sent since this task's last delivery point
    // comes before a call that might sleep on it.
    task::signal::deliver_native_before_call();
    if nr == 0 {
        exit(frame.arg(0) as u32);
    }
    let args = [
        frame.arg(0),
        frame.arg(1),
        frame.arg(2),
        frame.arg(3),
        frame.arg(4),
    ];
    frame.set_ret(table(nr, args));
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
    super::linux::slow::end(probe, "native", nr, [args[0], args[1], args[2]]);
    // A task this call woke may outrank the caller (P1.1): run it now.
    task::syscall_return_point();
}

/// The native syscall table: `nr` with its five arguments (`a[0]` is the
/// first). Syscall 0 (`exit`) never returns and is handled by the caller.
#[inline(always)]
fn table(nr: u64, a: [u64; 5]) -> u64 {
    match nr {
        1 => sys_write(a[0], a[1]),
        2 => sys_read_char(),
        3 => sys_read_file(a[0], a[1], a[2]),
        4 => sys_sbrk(a[0]),
        // 5: the native Messenger surface (issue #69): `a[0]` is the op code,
        // `a[1]` points at a `MsgArgs` block and `a[2]` at a `MsgResult` block.
        5 => crate::ipc::syscalls::dispatch(a[0], a[1], a[2]),
        // 6..9: the service supervision surface (issue #93). 6 was the
        // command-line `spawn`, retired for `spawnv` (31, fs F3): it falls
        // through to the unknown-syscall failure.
        7 => sys_wait(a[0]),
        8 => sys_clock(),
        // 9: `args(buf, len, which)`, the caller's argv/envp block.
        9 => sys_args(a[0], a[1], a[2]),
        // 10: the credential gate (issue #101), see the module docs.
        10 => sys_creds(a[0], a[1], a[2]),
        // 11: per-uid quota introspection (issue #103), read-only.
        11 => sys_quota(a[0]),
        // 12: the display device grant (issue #113), see the module docs.
        12 => crate::display::dispatch(a[0], a[1], a[2]),
        // 13: scheduler task-list introspection (MCP debug bridge Phase 2),
        // read-only.
        13 => sys_tasks(a[0]),
        // 14: the system-stats snapshot (issue #144), read-only and available
        // to every task; see `crate::sysinfo` and the module docs.
        14 => crate::sysinfo::dispatch(a[0], a[1], a[2]),
        // 15..22: the shell's filesystem calls, `power`, and `fsync` (issue
        // #6, #260). 28: `append_file` (the application installer writes
        // files larger than one `write_file`); 30: `read_at`, a bounded read
        // at an offset, so a reader of a big file never makes the kernel hold
        // all of it; 32: `chmod(path, mode)` (fs F3), so the package manager
        // marks an app's `bin/` files executable.
        15..=22 | 28 | 30 | 32 => fsops::dispatch(nr, a[0], a[1], a[2]),
        // 23: the device syscall (issue #240): userspace drivers claim a device
        // and reach its BARs, ports, config space and interrupt through a
        // `Device` handle; see `crate::dev::syscall`.
        23 => crate::dev::syscall::dispatch(a[0], a[1], a[2], a[3], a[4]),
        // 24: the native wall clock (issue #369), see `super::wallsys`.
        24 => super::wallsys::dispatch(a[0], a[1]),
        // 25: the raw input event bus (`docs/input-plan.md`), `inputd` only.
        25 => crate::input::rawsys::dispatch(a[0], a[1], a[2]),
        // 26: random bytes from the kernel CSPRNG (docs/networking-plan.md N2),
        // open to every task; see `super::randsys`.
        26 => super::randsys::dispatch(a[0], a[1]),
        // 27: the `AF_INET` pump, `netd` only (docs/networking-plan.md N5);
        // see `super::inetsys`.
        27 => super::inetsys::dispatch(a[0], a[1], a[2], a[3]),
        // 29: `kill(slot, sig)`, a supervisor ending one task it started
        // (`init` stops an app the package manager is removing).
        29 => super::killsys::dispatch(a[0], a[1]),
        // 31: `spawnv(req)`, the argv-vector spawn (fs F3), see
        // `super::spawnv`.
        31 => sys_spawnv(a[0]),
        // 33: the storage surface: a user-space block provider (`usbd`)
        // serving a disk, and `init`'s late home mount; see
        // `crate::block::provider::sys`.
        33 => crate::block::provider::sys::dispatch(a[0], a[1], a[2], a[3], a[4]),
        // 34: the monotonic nanosecond clock and sleep (P2.4), open to every
        // task; see `super::timesys`.
        34 => super::timesys::dispatch(a[0], a[1]),
        // 35: user-space filesystems: a daemon mounted at `/mnt/<name>`
        // serving the VFS (docs/smb-plan.md F1); see `crate::fs::fuse::sys`.
        35 => crate::fs::fuse::sys::dispatch(a[0], a[1], a[2], a[3], a[4]),
        _ => u64::MAX,
    }
}

/// Test-harness entry into the native syscall surface (issue #62 pattern):
/// drive one syscall's handler exactly as [`dispatch`] would, without the
/// ring transition or the entry and return work. Compiled only for the
/// in-kernel suite.
///
/// Syscall 2 (`read_char`) is only safe when the task's stdin is redirected
/// (a terminal stdin would park on the key queue, which the harness never
/// feeds).
#[cfg(lazyos_tests)]
pub fn dispatch_for_test(nr: u64, a1: u64, a2: u64, a3: u64) -> u64 {
    if nr == 0 {
        return u64::MAX;
    }
    table(nr, [a1, a2, a3, 0, 0])
}
