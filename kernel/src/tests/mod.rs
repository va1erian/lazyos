//! In-kernel test harness and suite (issue #62).
//!
//! Exempt from the kernel's `unwrap_used`/`expect_used` lints (issue #486).
//!
//! Compiled only when the image is built with `LAZYOS_TESTS=1`; `kernel_main`
//! then calls [`run`] instead of the normal boot. Every test prints exactly one
//! machine-parseable line to serial:
//!
//! ```text
//! TEST:<name>:PASS
//! TEST:<name>:FAIL:<detail>
//! TEST:SUMMARY:PASS=<n> FAIL=<n>
//! ```
//!
//! `tools/test/run.py` turns those lines into `docs/test/report.md` + `report.json`.
//!
//! The suite is split one file per subsystem under this directory (issue
//! #194), grouped here into [`SUITE`] in the order they must run: task tests
//! need the address-space helpers exercised first, and a couple of
//! `hardening_suite` regressions recurse until the kernel stack overflows, so
//! they stay last within their own suite's table. Add a new subsystem's tests
//! as its own `mod`, with a `CASES` table colocated with its test bodies, and
//! list it in [`SUITE`] below.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::mem::aspace::Fault;
use crate::mem::PhysAddr;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::mem::vma::{Kind, Prot};
use crate::{mem, process, task};

/// A test body: `Err(detail)` fails the test.
type Test = fn() -> Result<(), String>;

// ---------------------------------------------------------------------------
// Shared helpers
//
// Every suite file below reaches these through `use super::*;`: privacy in
// Rust flows down the module tree, so items defined directly here (rather
// than re-exported from a child module) are visible to every suite module
// and their own sub-modules without any extra `pub` plumbing.
// ---------------------------------------------------------------------------

/// Raw page-table entry bits (the public CPU-visible layout; COW uses bit 9).
const PTE_PRESENT: u64 = 1 << 0;
const PTE_WRITABLE: u64 = 1 << 1;
const PTE_USER: u64 = 1 << 2;
const PTE_ADDR: u64 = 0x000F_FFFF_FFFF_F000;
const COW_BIT: u64 = 1 << 9;

/// First virtual address the suite uses for scratch user mappings.
const TEST_VA: u64 = 0x0040_0000;

macro_rules! check {
    ($cond:expr, $($arg:tt)*) => {
        if !($cond) {
            return Err(format!($($arg)*));
        }
    };
}

/// Walk `table` to the 4 KiB PTE for `va`, if mapped. Scratch mappings are 4 KiB;
/// huge-page entries are not expected.
fn raw_entry(table: crate::mem::AddressSpace, va: u64) -> Option<u64> {
    let mut phys = crate::arch::aspace::root_for_test(table).as_u64();
    let mut entry = 0u64;
    for shift in [39u64, 30, 21, 12] {
        let ptr = mem::phys_view(PhysAddr::new(phys), crate::mem::PAGE_SIZE as usize).cast::<u64>();
        // Safety: `phys` is a live page table reachable through the physical map.
        entry = unsafe { ptr.add(((va >> shift) & 0x1ff) as usize).read_volatile() };
        if entry & PTE_PRESENT == 0 {
            return None;
        }
        phys = entry & PTE_ADDR;
    }
    Some(entry)
}

/// Every table entry above the leaf of `va` in `table` (PML4, PDPT and PD) is present, writable and
/// user-accessible. A CPU takes the *lowest* R/W bit of the walk, so a writable leaf under a read-only
/// parent is a write fault no handler can resolve: the leaf is not COW, the VMA allows the store (issue #853).
fn parents_writable(table: crate::mem::AddressSpace, va: u64) -> Result<(), String> {
    let chain = mem::pte_chain(table, va);
    for (level, name) in ["pml4", "pdpt", "pd"].into_iter().enumerate() {
        let entry = chain[level];
        check!(
            entry & PTE_PRESENT != 0,
            "the {name} entry above {va:#x} is not present"
        );
        check!(
            entry & PTE_WRITABLE != 0 && entry & PTE_USER != 0,
            "the {name} entry {entry:#x} above {va:#x} is not writable and user-accessible"
        );
    }
    Ok(())
}

/// Clears the R/W bit of the `level` entry (0 PML4, 1 PDPT, 2 PD) on `table`'s walk for `va`: a table
/// as an older kernel built it, for the paths that must repair one.
fn make_parent_read_only(
    table: crate::mem::AddressSpace,
    va: u64,
    level: usize,
) -> Result<(), String> {
    let mut phys = crate::arch::aspace::root_for_test(table).as_u64();
    for (depth, shift) in [39u64, 30, 21].into_iter().enumerate() {
        let ptr = mem::phys_view(PhysAddr::new(phys), crate::mem::PAGE_SIZE as usize).cast::<u64>();
        // Safety: `phys` is a live page table reachable through the physical map.
        let slot = unsafe { ptr.add(((va >> shift) & 0x1ff) as usize) };
        let entry = unsafe { slot.read_volatile() };
        check!(
            entry & PTE_PRESENT != 0,
            "no table at level {depth} for {va:#x}"
        );
        if depth == level {
            // Safety: as above; nothing else uses this scratch table.
            unsafe { slot.write_volatile(entry & !PTE_WRITABLE) };
            return Ok(());
        }
        phys = entry & PTE_ADDR;
    }
    Err(format!("no level {level}"))
}

/// Physical frame backing `va` in `table`.
fn frame_of(table: crate::mem::AddressSpace, va: u64) -> Result<u64, String> {
    let entry = raw_entry(table, va).ok_or_else(|| format!("no mapping for {va:#x}"))?;
    Ok(entry & PTE_ADDR)
}

/// Deterministic per-page fill pattern (never all-zero, so a stale zeroed frame
/// cannot pass by accident).
fn fill_frame(phys: u64, seed: u8) {
    let ptr = mem::phys_view(PhysAddr::new(phys), crate::mem::PAGE_SIZE as usize);
    for i in 0..4096usize {
        // Safety: the frame is mapped writable through the physical memory map.
        unsafe { ptr.add(i).write_volatile(pattern_byte(seed, i)) };
    }
}

/// Whether `phys` still holds the pattern written by [`fill_frame`].
fn frame_matches(phys: u64, seed: u8) -> bool {
    let ptr = mem::phys_view(PhysAddr::new(phys), crate::mem::PAGE_SIZE as usize);
    for i in 0..4096usize {
        // Safety: the frame is mapped readable through the physical memory map.
        let got = unsafe { ptr.add(i).read_volatile() };
        if got != pattern_byte(seed, i) {
            return false;
        }
    }
    true
}

fn pattern_byte(seed: u8, index: usize) -> u8 {
    seed ^ (index as u8).wrapping_mul(31)
}

fn page_seed(iteration: u32, page: usize) -> u8 {
    (iteration as u8).wrapping_mul(31) ^ (page as u8).wrapping_mul(17)
}

fn to_string(error: &'static str) -> String {
    error.into()
}

/// An 8 KiB scratch stack mapped at a user address in the current table, for
/// tests that build signal or exception frames: the frame builders only
/// accept user addresses, and kernel heap and stack memory lives in the
/// kernel half. Each stack gets its own address; dropping it unmaps the range
/// and frees its frames.
pub(crate) struct UserStack {
    table: crate::mem::AddressSpace,
    base: u64,
}

impl UserStack {
    const AREA: u64 = 0x7e00_0000_0000;
    const SIZE: u64 = 8192;

    pub(crate) fn new() -> Result<UserStack, String> {
        static NEXT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
        let slot = NEXT.fetch_add(1, core::sync::atomic::Ordering::Relaxed) % 4096;
        let base = Self::AREA + slot * 0x1_0000;
        let table = mem::active_space();
        process::map_range(table, base, base + Self::SIZE).map_err(to_string)?;
        Ok(UserStack { table, base })
    }

    fn base(&self) -> u64 {
        self.base
    }

    pub(crate) fn top(&self) -> u64 {
        self.base + Self::SIZE
    }
}

impl Drop for UserStack {
    fn drop(&mut self) {
        mem::vma::remove(self.table, self.base, self.top());
        mem::unmap_range(self.table, self.base, self.top());
    }
}

mod acl_suite;
mod ahci_suite;
pub mod arch_contract;
mod block_sleep_suite;
mod block_suite;
mod boot_io_suite;
mod boot_media_suite;
mod boot_trace_suite;
mod bufops;
mod child_process_suite;
mod chmod_suite;
mod completion_suite;
mod confd_suite;
mod confine_suite;
mod connect_suite;
mod credentials_suite;
mod crypto_suite;
mod deadline_suite;
mod dev_suite;
mod display_suite;
mod endpoint_fd_suite;
mod exec_perm_suite;
mod ext2_suite;
mod fault_resident_suite;
mod fault_suite;
mod firmware_suite;
mod forensics_exit_suite;
mod forensics_sched_suite;
mod forensics_suite;
mod fs_suite;
mod fsops_suite;
mod fuse_suite;
mod gpt_suite;
mod guard_process_suite;
mod guard_report_suite;
mod guard_suite;
mod guard_window_suite;
mod hardening_suite;
mod heap_slab_suite;
mod heap_suite;
mod input_bus_suite;
mod ipc_channel_suite;
mod ipc_shared_suite;
mod ipc_suite;
mod irq_window_deadline;
mod irq_window_suite;
mod itimer_suite;
mod keyboard_suite;
mod label_suite;
mod limits_suite;
mod lines;
mod linux_compat_suite;
mod linux_suite;
mod loader_suite;
mod mem_suite;
mod messenger_suite;
mod mount_suite;
mod mux_suite;
mod native_exec_suite;
mod notify_suite;
mod nvme_suite;
mod overlay_suite;
mod partition_suite;
mod pipe_suite;
mod poll_keys_epoll;
mod poll_keys_inet;
mod poll_keys_suite;
mod power_suite;
mod preempt_lock_suite;
mod preempt_wake_suite;
mod provider_suite;
mod pty_echo_suite;
mod quota_enforce_suite;
mod quota_suite;
mod ramdisk_suite;
mod registry_suite;
mod relax_suite;
mod runq_suite;
mod sched_suite;
mod serial_ring_suite;
mod serial_suite;
mod service_suite;
mod signal_suite;
mod slab_suite;
mod smp_entry_suite;
mod smp_idle_suite;
mod smp_sched_suite;
mod smp_space_suite;
mod smp_tlb_suite;
mod spawn_suite;
mod stats_suite;
mod suite;
#[cfg(lazyos_dbgd)]
mod sysinfo_klog_suite;
mod sysinfo_procmem_suite;
mod sysinfo_suite;
mod task_suite;
mod timed_suite;
mod topics_gate_suite;
mod topics_suite;
mod trace_suite;
mod transfer_gate_suite;
mod vfs_unlock_suite;
mod virtio_modern_suite;
mod virtio_suite;
mod waitset_ext_suite;
mod waitset_obj_suite;
mod waitset_suite;
mod wallclock_suite;
#[cfg(target_arch = "x86_64")]
#[path = "x86_64/mod.rs"]
mod x86;

/// The run order (load-bearing; see the module doc). The table lives in
/// [`suite`] so this file stays under its budget.
use suite::SUITE;

/// Run the suite, print the results, and halt.
pub fn run() -> ! {
    serial_println!("LazyOS: kernel test mode (LAZYOS_TESTS=1)");
    // Tests build address spaces and task frames, so load the GDT/IDT/PIT as a
    // normal boot does. Interrupts stay disabled and the scheduler never starts.
    crate::init_hardware();

    let (mut pass, mut fail) = (0usize, 0usize);
    // `LAZYOS_TEST_FILTER=inet cargo build` (or `tools/test/run.py` with the
    // variable set) runs only the tests whose name contains the text, for a
    // quick turn while working on one subsystem. Commas separate
    // alternatives (`deadline,timer`); empty ones are ignored, so unset,
    // empty or only commas runs everything.
    let filter = option_env!("LAZYOS_TEST_FILTER").unwrap_or("");
    let parts = || filter.split(',').filter(|part| !part.is_empty());
    let all = parts().next().is_none();
    for suite in SUITE {
        for (name, test) in *suite {
            if !all && !parts().any(|part| name.contains(part)) {
                continue;
            }
            crate::trace::test!("{name}:START");
            // The harness runs with interrupts off between tests; that gap is
            // not time lost to a syscall, so do not catch it up (issue #344).
            crate::arch::time::resync();
            match test() {
                Ok(()) => {
                    pass += 1;
                    crate::trace::test!("{name}:PASS");
                }
                Err(detail) => {
                    fail += 1;
                    let detail = detail.replace('\n', " ");
                    match crate::task::chaos::seed() {
                        // The seed replays the interleaving (`task::chaos`).
                        Some(seed) => crate::trace::test!("{name}:FAIL:{detail} seed={seed:#x}"),
                        None => crate::trace::test!("{name}:FAIL:{detail}"),
                    }
                }
            }
        }
    }
    crate::trace::test!("SUMMARY:PASS={pass} FAIL={fail}");
    // The kernel task's loop, which drains a backlog (`serial::service`), is
    // this suite: a chatty last case left its tail and the summary queued.
    crate::serial::flush_final();
    debug_exit(fail == 0);
    crate::halt();
}

/// Ask QEMU to exit through `isa-debug-exit` (issue #9): `cargo run --
/// --headless` then ends with the suite's verdict as its exit status (0x10 is
/// success, 0x11 failure; QEMU reports `(value << 1) | 1`). Without that
/// device attached (the tools/ runners) the write is ignored and the caller
/// halts as before.
fn debug_exit(success: bool) {
    const ISA_DEBUG_EXIT_PORT: u16 = 0xf4;
    let code: u32 = if success { 0x10 } else { 0x11 };
    // SAFETY: port 0xf4 is the isa-debug-exit device's register when present
    // and unclaimed otherwise; writing to it has no effect beyond ending the VM.
    unsafe { crate::platform::pio::outl(ISA_DEBUG_EXIT_PORT, code) };
}
