//! The gates on WebAssembly: where the neutral kernel is entered. A Worker
//! cannot be interrupted, so the tick is delivered by the backend itself at
//! the points a CPU would take it (the mask opening, an idle wait, an
//! interrupt window), through the same scheduler gate x86-64's timer
//! handler calls. The syscall gate is the import a program calls (WA2);
//! the rest are `#[no_mangle]`, as in the `null` backend, so the neutral
//! kernel behind them stays reachable for the target checks.

use super::trap::{Frame, TrapFrame};
use crate::mem::aspace::Fault;
use core::sync::atomic::{AtomicBool, Ordering};

/// Set while a tick runs: the mask opening inside it must not nest one.
static IN_TICK: AtomicBool = AtomicBool::new(false);

/// Deliver the tick if the mask is open, the tick released and a period
/// has passed since the last one: the scheduler gate, from a kernel frame,
/// with the mask closed as a handler runs. The scheduler may only keep the
/// interrupted context: moving to another task needs that task's own host
/// thread, which WA1b's one Worker does not have.
pub(super) fn tick_if_due() {
    if !super::irq::enabled() || !super::timer::tick_open() || !super::time::period_due() {
        return;
    }
    if IN_TICK.swap(true, Ordering::Acquire) {
        return;
    }
    super::irq::disable();
    let mut frame = Frame::default();
    let base = core::ptr::addr_of_mut!(frame) as usize as u64;
    // As x86-64's `schedule_gate`: the scheduler runs under the entry lock.
    // SAFETY: `base` is the address of `frame`, a frame in the saved layout.
    let interrupted = unsafe { TrapFrame::saved(base) };
    crate::sync::entry::enter(interrupted.user_mode(), interrupted.pc());
    let next = crate::task::schedule(base, true);
    // SAFETY: `schedule` returned `base` or a saved frame of another task.
    crate::sync::entry::leave(unsafe { TrapFrame::saved(next) }.user_mode());
    IN_TICK.store(false, Ordering::Release);
    if next != base {
        panic!("the tick picked another task: switching needs a host thread per task (WA2)");
    }
    // Back as the handler found it: open, without delivering again.
    super::irq::reopen();
}

/// The tick inside an interrupt window (`latency::window`): the clock and
/// the window's count only, as x86-64's `window_tick`.
pub(super) fn window_tick_if_due() {
    if !super::timer::tick_open() || !super::time::period_due() {
        return;
    }
    let periods = super::time::periods_since_last();
    crate::task::TICKS.fetch_add(periods, Ordering::Relaxed);
    crate::latency::window::count_tick(periods);
    crate::platform::window_poll();
}

/// Sleep on the host until the next tick boundary, then take it. The
/// host's sleep may end a little early (its timeout is in milliseconds), so
/// it sleeps again for what is left: a wait for a deadline, never a poll.
///
/// With no tick to come (held, or before calibration) it sleeps one period
/// and returns: a CPU's `hlt` would wait for any interrupt, and a Worker
/// has no other, so a caller's wait loop sleeps rather than spins.
pub(super) fn sleep_to_tick() {
    if !super::timer::tick_open() || super::time::cycles_per_tick() == 0 {
        crate::platform::host::sleep_ns(super::time::PERIOD_NS);
        return;
    }
    while super::timer::tick_open() && !super::time::period_due() {
        crate::platform::host::sleep_ns(super::time::until_next_tick().max(1));
    }
    tick_if_due();
}

/// A syscall from user mode, by its frame (the import gate of WA2).
#[no_mangle]
fn wasm_syscall_gate(frame: TrapFrame) {
    crate::sync::entry::enter(frame.user_mode(), frame.pc());
    crate::process::gate::dispatch(&frame);
    crate::sync::entry::leave(frame.user_mode());
}

/// A device interrupt on `line` (the page's doorbells, WA3).
#[no_mangle]
fn wasm_line(line: u8) {
    crate::perf::irq_entry();
    crate::dev::irq::dispatch(line);
    crate::dev::intx::service_in_interrupt();
    crate::perf::irq_exit();
}

/// A message interrupt, the `index`th vector.
#[no_mangle]
fn wasm_message(index: u8) {
    crate::dev::msi::dispatch(index);
}

/// A fault the backend decoded as `fault` (a copy seam refused), or another
/// exception; whether a handler was entered.
#[no_mangle]
fn wasm_fault(frame: TrapFrame, fault: Option<Fault>, sig: u8, code: i32, addr: u64) -> bool {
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

/// The hang report: whether each lock it would take is free, then the report.
#[no_mangle]
fn wasm_report(out: &mut dyn core::fmt::Write) -> core::fmt::Result {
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

/// A CPU the host started, entering the kernel (another Worker, WA2).
#[no_mangle]
fn wasm_cpu_start() -> ! {
    crate::task::idle::start_ap()
}

/// This CPU leaves for good.
#[no_mangle]
fn wasm_cpu_stop() -> ! {
    crate::task::exit_cpu()
}
