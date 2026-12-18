//! What a backend's gates call in the neutral kernel: the syscall, the
//! scheduler, the tick, device interrupts, faults, the hang report and the
//! start and stop of a CPU. On x86-64 the IDT, the `syscall` entry and the
//! NMI handler call these. Nothing calls them on the `null` CPU; each is
//! `#[no_mangle]` so the kernel behind it stays reachable, and so checked
//! for dead code and unused imports, on the target checks. A real backend's
//! gates call the same functions in the same order.

use super::trap::TrapFrame;
use crate::mem::aspace::Fault;

/// A syscall from user mode, by its frame.
#[no_mangle]
fn null_syscall_gate(frame: TrapFrame) {
    crate::sync::entry::enter(frame.user_mode(), frame.pc());
    crate::process::gate::dispatch(&frame);
    crate::sync::entry::leave(frame.user_mode());
}

/// The scheduler gate: a tick (`tick`) or a voluntary switch from the frame
/// at `base`; returns the frame to resume.
#[no_mangle]
fn null_schedule_gate(base: u64, tick: bool) -> u64 {
    crate::task::schedule(base, tick)
}

/// The tick, `periods` timer periods after the previous one.
#[no_mangle]
fn null_tick(periods: u64) {
    crate::latency::window::count_tick(periods);
    crate::task::preempt_point();
}

/// A device interrupt on `line`.
#[no_mangle]
fn null_line(line: u8) {
    crate::perf::irq_entry();
    crate::dev::irq::dispatch(line);
    crate::dev::intx::service_in_interrupt();
    crate::perf::irq_exit();
}

/// A message interrupt, the `index`th vector.
#[no_mangle]
fn null_message(index: u8) {
    crate::dev::msi::dispatch(index);
}

/// A page fault the address-space backend decoded as `fault`, or another
/// exception (`sig`, `code`, `addr`); whether a handler was entered.
#[no_mangle]
fn null_fault(frame: TrapFrame, fault: Option<Fault>, sig: u8, code: i32, addr: u64) -> bool {
    crate::sync::entry::fault_gate(
        frame.user_mode(),
        frame.pc(),
        || match fault {
            Some(fault) => crate::task::signal::deliver_fault(frame, fault),
            None => crate::task::signal::deliver_exception(frame, sig, code, addr),
        },
        |_| frame.user_mode(),
    )
}

/// The hang report another CPU asked for: whether each lock it would take is
/// free, then the report.
#[no_mangle]
fn null_report(out: &mut dyn core::fmt::Write) -> core::fmt::Result {
    let held = crate::serial::locked()
        || crate::fs::vfs_locked()
        || crate::mem::heap_locked()
        || crate::task::signal::registry_locked()
        || crate::task::diag::table_locked();
    if held || crate::sync::entry::holder().is_some() {
        return Ok(());
    }
    let _ = crate::task::interrupted_quiet_context(false);
    crate::task::diag::write_report(&mut Adapter(out))
}

/// `impl Write` over a `dyn Write`.
struct Adapter<'a>(&'a mut dyn core::fmt::Write);

impl core::fmt::Write for Adapter<'_> {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        self.0.write_str(text)
    }
}

/// A CPU the backend started, entering the kernel.
#[no_mangle]
fn null_cpu_start() -> ! {
    crate::task::idle::start_ap()
}

/// This CPU leaves for good (a stop request).
#[no_mangle]
fn null_cpu_stop() -> ! {
    crate::task::exit_cpu()
}
