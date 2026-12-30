//! Native syscall 21: `power(op, arg)`, the last step of an orderly shutdown
//! (docs/shutdown.md) and of `reboot` (issue #6).
//!
//! Stopping the machine is system administration, so the caller must hold
//! `CAP_SYS_ADMIN` (the same gate as binding the display grant); anyone else
//! gets `-EPERM` and nothing happens. The gate is checked before the operation
//! is even decoded, so an unprivileged task cannot probe which ops exist.
//!
//! `init` is the only caller in a running system: it quiesces userspace first
//! and calls [`REBOOT`] or [`SHUTDOWN`] last. Before it starts it arms the
//! [`watchdog`] with [`ARM_WATCHDOG`], so a supervisor that hangs or dies
//! half-way through still ends with synced filesystems and a stopped machine.
//!
//! This file is the policy (the gate, the sync, the log); how the machine
//! resets or turns off is the power seam, `platform::power`.

use crate::ipc::credentials::{self, CAP_SYS_ADMIN};
use crate::task;

#[path = "power_watchdog.rs"]
pub mod watchdog;

/// `op` values.
pub const REBOOT: u64 = 0;
pub const SHUTDOWN: u64 = 1;
/// Arm the shutdown watchdog: `arg` is the stop ([`REBOOT`] or [`SHUTDOWN`])
/// the kernel forces if the machine is still running
/// [`watchdog::TIMEOUT_TICKS`] later. One-way: there is no disarm, and a
/// second arm never postpones the first deadline.
pub const ARM_WATCHDOG: u64 = 2;

const EPERM: i64 = 1;
const EINVAL: i64 = 22;

/// Why a power request was refused.
#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    NotPermitted,
    BadOp,
}

/// Validate a request: `Ok(op)` when the caller may do it.
pub fn authorize(op: u64, arg: u64) -> Result<u64, Refusal> {
    if !credentials::of(task::current()).has_cap(CAP_SYS_ADMIN) {
        return Err(Refusal::NotPermitted);
    }
    match op {
        REBOOT | SHUTDOWN => Ok(op),
        ARM_WATCHDOG if is_stop(arg) => Ok(op),
        _ => Err(Refusal::BadOp),
    }
}

/// Whether `op` stops the machine (what the watchdog may force).
pub fn is_stop(op: u64) -> bool {
    op == REBOOT || op == SHUTDOWN
}

/// The syscall body. Returns on refusal and for [`ARM_WATCHDOG`]; a permitted
/// stop never returns (the machine resets, powers off, or halts).
pub fn dispatch(op: u64, arg: u64) -> u64 {
    match authorize(op, arg) {
        Ok(ARM_WATCHDOG) => {
            watchdog::arm(arg, task::ticks());
            0
        }
        // The in-kernel suite proves the gate only: acting would end the VM.
        #[cfg(lazyos_tests)]
        Ok(_) => 0,
        #[cfg(not(lazyos_tests))]
        Ok(op) => stop(op),
        Err(Refusal::NotPermitted) => (-EPERM) as u64,
        Err(Refusal::BadOp) => (-EINVAL) as u64,
    }
}

/// Sync and stop the machine with `op` ([`REBOOT`] or anything else for
/// power-off).
#[cfg_attr(lazyos_tests, allow(dead_code))] // the suite proves the gate only
pub(crate) fn stop(op: u64) -> ! {
    if op == REBOOT {
        reboot()
    } else {
        shutdown()
    }
}

/// Flush every filesystem before the machine stops, so a clean shutdown leaves
/// a consistent volume (the ext2 data volume is marked clean here). Runs with
/// interrupts off, as any syscall's work: the block drivers and the mount
/// lock park while they wait, so other tasks still run. A failure is logged,
/// never fatal -- the stop proceeds, and the volume stays dirty so the next
/// mount knows.
#[cfg_attr(lazyos_tests, allow(dead_code))] // the suite proves the gate only
fn sync_filesystems() {
    // Everything but the kernel task and the caller should be gone by now:
    // `init` stops userspace first. A survivor may still be writing, so say so
    // (the sync itself is still safe: each write is atomic under the VFS lock).
    // Out of the slots tasks may use (the per-CPU idle slots are never one,
    // `task::idle`).
    let usable = crate::limits::task_max().min(task::idle::TASK_SLOTS);
    let busy = usable.saturating_sub(task::free_slots() + 2);
    if busy > 0 {
        crate::serial_println!("power: warning: {} other task slot(s) in use at sync", busy);
    }
    match crate::fs::sync_all() {
        Ok(()) => crate::serial_println!("power: filesystems synced"),
        Err(error) => crate::serial_println!("power: sync failed: {}", error.message()),
    }
    // NVMe controllers write their caches back and say when power may go
    // (docs/nvme-install-plan.md N1); nothing writes after this.
    crate::block::nvme::shutdown_all();
    // AHCI disks flush their caches (docs/ahci-plan.md A3). `shutdown` also
    // parks them; a reboot leaves them spinning.
    crate::block::ahci::flush_all();
}

#[cfg_attr(lazyos_tests, allow(dead_code))] // the suite proves the gate only
fn reboot() -> ! {
    crate::serial_println!("power: reboot requested");
    crate::serial::flush();
    sync_filesystems();
    // The sync line is the last one an installer waits for: it must be out
    // before the machine goes (a full ring drops lines, issue #857), and so
    // must the word that some were dropped.
    crate::serial::flush_final();
    crate::arch::irq::disable();
    // SAFETY: an authorized reboot (a CAP_SYS_ADMIN caller, or the watchdog
    // acting for one), filesystems synced, interrupts off.
    unsafe { crate::platform::power::reset() }
}

#[cfg_attr(lazyos_tests, allow(dead_code))] // the suite proves the gate only
fn shutdown() -> ! {
    crate::serial_println!("power: shutdown requested");
    crate::serial::flush();
    sync_filesystems();
    crate::block::ahci::standby_all();
    // Resolve the machine's plan before the last serial flush, so the log
    // says what is about to be written, or why nothing is.
    let plan = crate::platform::power::off_plan();
    crate::serial_println!("power: {}", plan.describe());
    crate::serial::flush_final();
    crate::arch::irq::disable();
    // SAFETY: a power-off by a CAP_SYS_ADMIN caller (or the watchdog),
    // filesystems synced and interrupts off.
    unsafe { crate::platform::power::power_off(plan) }
}
