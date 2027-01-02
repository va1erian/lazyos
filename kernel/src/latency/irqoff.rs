//! Interrupts-off accounting per syscall: how long each syscall kept the CPU
//! deaf to interrupts at a stretch, worst case, since boot.
//!
//! A *span* starts wherever a syscall's code begins to run with interrupts
//! off (the gate's entry, the return from a [`super::window`], a `nap` or
//! a park) and ends wherever they come back on (a window, `nap`, a park, the
//! return to user mode). Each span is charged to the syscall the current task
//! is in; the per-syscall maximum is kept, and each new maximum of
//! [`REPORT_US`] or more is logged as
//! `IRQOFF:MAX abi=<native|linux|kernel|wasi> nr=<n> us=<n> over=<n> missed_ticks=<n>
//! dropped=<n> from=<file:line> to=<file:line>` (`over`: spans past the bound so far;
//! `missed_ticks`: timer periods the clock had to catch up, `arch::time`;
//! `from`/`to`: where the span began and ended, so the stretch that lacks a
//! poll point lies between those two lines). This generalises the i8042's
//! `PS2:GAP` to every syscall; [`super::window`] is what keeps the spans short.
//!
//! A report is queued when the span closes and written when the next span
//! starts, where each byte the UART takes is a poll point again: writing it
//! inside `close` (interrupts off, no span open) would itself be a long
//! stretch at a real UART's baud rate. A report that finds the serial port
//! busy stays queued for the next span; past [`QUEUE_LEN`] waiting ones the
//! oldest is dropped and counted (`dropped=` on the next report).
//!
//! Under a hypervisor a span also contains any time the host did not run the
//! vCPU, so a record in a trivial syscall on a loaded host is noise; a
//! stretch really missing a poll point shows up in every run.
//!
//! Spans outside syscalls (the kernel task's own `without_interrupts`
//! sections, interrupt handlers) are not charged here.

use core::panic::Location;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use spin::Mutex;

use crate::arch::{cpu, time};
use crate::task::MAX_TASKS;

/// Spans this long or longer break the latency bound and are logged.
pub const REPORT_US: u64 = 2_000;
/// Native (`int 0x80`) syscall numbers tracked; higher ones share the last.
pub const NATIVE_SLOTS: usize = 64;
/// Linux syscall numbers tracked; higher ones share the last.
pub const LINUX_SLOTS: usize = 512;

/// Tag for a native syscall number (the same bit `process::gate` uses).
const NATIVE: u64 = 1 << 63;
/// Tag for a kernel section ([`kernel_section`]).
const KERNEL: u64 = 1 << 62;
/// Tag for a WASI call (the wasm kernel's WASI personality, stage WA4a);
/// also what `LAST_SYSCALL` and perf record it under.
pub const WASI: u64 = 1 << 61;
/// WASI functions tracked (preview 1 has 46); higher ones share the last.
const WASI_SLOTS: usize = 64;
/// Marks "no syscall" in [`Cpu::irqoff::nr`] (per CPU, `arch::cpu::local`).
const NONE: u64 = u64::MAX;

type Site = Location<'static>;

/// Worst span per syscall, in TSC cycles.
static MAX_NATIVE: [AtomicU64; NATIVE_SLOTS] = [const { AtomicU64::new(0) }; NATIVE_SLOTS];
static MAX_LINUX: [AtomicU64; LINUX_SLOTS] = [const { AtomicU64::new(0) }; LINUX_SLOTS];
static MAX_WASI: [AtomicU64; WASI_SLOTS] = [const { AtomicU64::new(0) }; WASI_SLOTS];
static MAX_KERNEL: AtomicU64 = AtomicU64::new(0);
/// The syscall each task is in (tagged), [`NONE`] outside one.
static TASK_NR: [AtomicU64; MAX_TASKS] = [const { AtomicU64::new(NONE) }; MAX_TASKS];
/// The tick each task entered that syscall at (`SCHED:STUCK` tells two calls
/// of the same number apart by it).
static TASK_ENTER: [AtomicU64; MAX_TASKS] = [const { AtomicU64::new(0) }; MAX_TASKS];
/// Spans that reached [`REPORT_US`].
static OVER: AtomicU64 = AtomicU64::new(0);

/// Reports waiting for the next span.
const QUEUE_LEN: usize = 8;

/// One new maximum to log.
#[derive(Clone, Copy)]
struct Report {
    tagged: u64,
    us: u64,
    over: u64,
    missed: u64,
    from: &'static Site,
    to: &'static Site,
}

/// Queued reports, oldest first, and reports dropped from a full queue.
/// Taken only with interrupts off and never while printing.
static QUEUE: Mutex<([Option<Report>; QUEUE_LEN], u64)> = Mutex::new(([None; QUEUE_LEN], 0));
/// Set while [`report_queued`] runs: a span its own printing starts must not
/// report again.
static REPORTING: AtomicBool = AtomicBool::new(false);

/// The gate entered native syscall `nr`: its first span starts.
#[track_caller]
pub fn enter_native(nr: u64) {
    enter(NATIVE | nr, Location::caller());
}

/// The gate entered Linux syscall `nr`.
#[track_caller]
pub fn enter_linux(nr: u64) {
    enter(nr, Location::caller());
}

/// The gate entered WASI function `nr` (its index in `wasiabi::FUNCS`).
#[cfg(target_arch = "wasm32")]
#[track_caller]
pub fn enter_wasi(nr: u64) {
    enter(WASI | nr, Location::caller());
}

fn enter(tagged: u64, at: &'static Site) {
    let me = crate::task::current();
    TASK_NR[me].store(tagged, Ordering::Relaxed);
    TASK_ENTER[me].store(crate::task::ticks(), Ordering::Relaxed);
    start(tagged, at);
}

/// The syscall task `slot` is inside: `(native, number, tick entered)`, or
/// `None` outside one (a kernel section is not a syscall). A WASI call
/// enters through the native gate's frame, so it reads as native, its
/// number keeping the [`WASI`] tag.
pub fn task_syscall(slot: usize) -> Option<(bool, u64, u64)> {
    let tagged = TASK_NR.get(slot)?.load(Ordering::Relaxed);
    if tagged == NONE || tagged & KERNEL != 0 {
        return None;
    }
    let entered = TASK_ENTER[slot].load(Ordering::Relaxed);
    if tagged & NATIVE != 0 {
        return Some((true, tagged & !NATIVE, entered));
    }
    if is_wasi(tagged) {
        return Some((true, tagged, entered));
    }
    Some((false, tagged, entered))
}

/// Whether `tagged` is a WASI call. Only the wasm kernel has them: on the
/// PC a Linux number with that bit set is a Linux number.
fn is_wasi(tagged: u64) -> bool {
    cfg!(target_arch = "wasm32") && tagged & (NATIVE | KERNEL) == 0 && tagged & WASI != 0
}

/// The ABI name and number of a call [`task_syscall`] reported:
/// `native`, `linux`, or `wasi` for a WASI call (native, tagged).
pub fn abi_of(native: bool, nr: u64) -> (&'static str, u64) {
    match (native, is_wasi(nr)) {
        (true, true) => ("wasi", nr & !WASI),
        (true, false) => ("native", nr),
        (false, _) => ("linux", nr),
    }
}

/// Test hook: make task `slot` look like it is inside syscall `nr` (entered
/// at tick `entered`), or outside any (`None`).
#[cfg(lazyos_tests)]
pub fn set_task_syscall_for_test(slot: usize, call: Option<(bool, u64, u64)>) {
    match call {
        Some((native, nr, entered)) => {
            TASK_NR[slot].store(if native { NATIVE | nr } else { nr }, Ordering::Relaxed);
            TASK_ENTER[slot].store(entered, Ordering::Relaxed);
        }
        None => TASK_NR[slot].store(NONE, Ordering::Relaxed),
    }
}

/// Run `f`, interrupts-off work of the kernel task (the periodic writeback,
/// disk statistics), as a span of its own: its poll points open interrupt
/// windows as a syscall's do, and its stretches are logged as `abi=kernel`.
/// Call with interrupts off from task context, never from an interrupt
/// handler.
#[track_caller]
pub fn kernel_section<R>(f: impl FnOnce() -> R) -> R {
    enter(KERNEL, Location::caller());
    let result = f();
    exit();
    result
}

/// The syscall returns to user mode: its last span ends.
#[track_caller]
pub fn exit() {
    close();
    TASK_NR[crate::task::current()].store(NONE, Ordering::Relaxed);
}

/// Interrupts go back on (or the task gives up the CPU): end the open span.
#[track_caller]
pub fn close() {
    let span = &cpu::local().irqoff;
    let start = span.start.swap(0, Ordering::Relaxed);
    let nr = span.nr.load(Ordering::Relaxed);
    if start == 0 || nr == NONE {
        return;
    }
    let from = span.from.load(Ordering::Relaxed);
    let cycles = time::cycles().wrapping_sub(start);
    if nr & KERNEL == 0 {
        crate::task::cputime::in_kernel(span.task.load(Ordering::Relaxed) as usize, cycles);
    }
    record(nr, cycles, from, Location::caller());
}

/// Whether the current task's syscall has an interrupts-off span open (we
/// are in that syscall, not in a handler that interrupted user mode, a sleep
/// or another task). The task check is a second line of defence: every path
/// that gives up the CPU closes the span first ([`paused`]).
#[inline]
pub fn span_open() -> bool {
    let span = &cpu::local().irqoff;
    span.start.load(Ordering::Relaxed) != 0
        && span.task.load(Ordering::Relaxed) == crate::task::current() as u64
}

/// How long the current task's span is open, in cycles; 0 without one.
pub fn open_cycles() -> u64 {
    let span = &cpu::local().irqoff;
    if !span_open() || span.nr.load(Ordering::Relaxed) & KERNEL != 0 {
        return 0;
    }
    time::cycles().wrapping_sub(span.start.load(Ordering::Relaxed))
}

/// Run `f`, which lets interrupts in or gives up the CPU (a voluntary
/// switch, a halt), outside the current span: the span ends before and,
/// only if one was open, starts again after. A switch from an interrupt
/// handler or an exit path therefore opens nothing for the task it returns
/// to.
#[track_caller]
pub fn paused<R>(f: impl FnOnce() -> R) -> R {
    let charged = span_open();
    close();
    let result = f();
    if charged {
        resume();
    }
    result
}

/// Interrupts are off again for the current task (after a window, a `nap`
/// or a park, possibly on another task's behalf after a switch).
#[track_caller]
pub fn resume() {
    let tagged = TASK_NR[crate::task::current()].load(Ordering::Relaxed);
    start(tagged, Location::caller());
}

fn start(tagged: u64, at: &'static Site) {
    let span = &cpu::local().irqoff;
    span.nr.store(tagged, Ordering::Relaxed);
    if tagged == NONE {
        span.start.store(0, Ordering::Relaxed);
        return;
    }
    span.from
        .store(at as *const Site as *mut Site, Ordering::Relaxed);
    span.task
        .store(crate::task::current() as u64, Ordering::Relaxed);
    let now = time::cycles();
    span.start.store(now, Ordering::Relaxed);
    super::window::restart(now);
    report_queued();
}

fn record(tagged: u64, cycles: u64, from: *const Site, to: &'static Site) {
    let slot = slot_of(tagged);
    let us = to_us(cycles);
    let over_bound = us >= REPORT_US;
    let over = if over_bound {
        OVER.fetch_add(1, Ordering::Relaxed) + 1
    } else {
        OVER.load(Ordering::Relaxed)
    };
    if cycles <= slot.load(Ordering::Relaxed) {
        return;
    }
    slot.store(cycles, Ordering::Relaxed);
    if over_bound {
        // SAFETY: the span's `from` (per CPU, `arch::cpu::local`) only ever
        // holds null or a `&'static Location`.
        let from = unsafe { from.as_ref() }.unwrap_or(to);
        let missed = time::missed_ticks();
        enqueue(Report {
            tagged,
            us,
            over,
            missed,
            from,
            to,
        });
    }
}

/// Queue `report`, dropping (and counting) the oldest when full.
fn enqueue(report: Report) {
    let mut queue = QUEUE.lock();
    let (slots, dropped) = &mut *queue;
    if slots[QUEUE_LEN - 1].is_some() {
        slots.rotate_left(1);
        slots[QUEUE_LEN - 1] = None;
        *dropped += 1;
    }
    if let Some(free) = slots.iter_mut().find(|slot| slot.is_none()) {
        *free = Some(report);
    }
}

/// Write the queued reports, oldest first, stopping (and keeping the rest)
/// when the serial port is busy.
fn report_queued() {
    if REPORTING.swap(true, Ordering::Relaxed) {
        return;
    }
    loop {
        let (next, dropped) = {
            let queue = QUEUE.lock();
            (queue.0[0], queue.1)
        };
        let Some(report) = next else { break };
        let (abi, nr) = split(report.tagged);
        let written = crate::serial::try_print(format_args!(
            "IRQOFF:MAX abi={abi} nr={nr} us={} over={} missed_ticks={} dropped={dropped} from={}:{} to={}:{}\n",
            report.us,
            report.over,
            report.missed,
            report.from.file(),
            report.from.line(),
            report.to.file(),
            report.to.line(),
        ));
        if !written {
            break;
        }
        let mut queue = QUEUE.lock();
        queue.0.rotate_left(1);
        queue.0[QUEUE_LEN - 1] = None;
        queue.1 = 0;
    }
    REPORTING.store(false, Ordering::Relaxed);
}

fn slot_of(tagged: u64) -> &'static AtomicU64 {
    match split(tagged) {
        ("native", nr) => &MAX_NATIVE[(nr as usize).min(NATIVE_SLOTS - 1)],
        ("kernel", _) => &MAX_KERNEL,
        ("wasi", nr) => &MAX_WASI[(nr as usize).min(WASI_SLOTS - 1)],
        (_, nr) => &MAX_LINUX[(nr as usize).min(LINUX_SLOTS - 1)],
    }
}

fn split(tagged: u64) -> (&'static str, u64) {
    if tagged & NATIVE != 0 {
        ("native", tagged & !NATIVE)
    } else if tagged & KERNEL != 0 {
        ("kernel", tagged & !KERNEL)
    } else if is_wasi(tagged) {
        ("wasi", tagged & !WASI)
    } else {
        ("linux", tagged)
    }
}

/// Cycles to microseconds (a timer period is 10 ms); 0 if uncalibrated.
pub fn to_us(cycles: u64) -> u64 {
    let per_tick = time::cycles_per_tick();
    if per_tick == 0 {
        return 0;
    }
    (cycles as u128 * 10_000 / per_tick as u128) as u64
}

/// Worst span charged to native syscall `nr`, in microseconds.
#[cfg_attr(not(lazyos_tests), allow(dead_code))]
pub fn max_native_us(nr: u64) -> u64 {
    to_us(slot_of(NATIVE | nr).load(Ordering::Relaxed))
}

/// Worst span of WASI function `nr` (the last slot for one past it), for
/// the suite.
#[cfg(all(lazyos_tests, target_arch = "wasm32"))]
pub fn max_wasi_us(nr: u64) -> u64 {
    to_us(slot_of(WASI | nr).load(Ordering::Relaxed))
}

/// Worst span of Linux syscall `nr` (the last slot for one past them),
/// read from the Linux table whatever bits `nr` has, for the suite.
#[cfg(all(lazyos_tests, target_arch = "wasm32"))]
pub fn max_linux_us(nr: u64) -> u64 {
    let slot = usize::try_from(nr).map_or(LINUX_SLOTS - 1, |nr| nr.min(LINUX_SLOTS - 1));
    to_us(MAX_LINUX[slot].load(Ordering::Relaxed))
}

/// Spans that reached [`REPORT_US`] since boot (or [`reset`]).
#[cfg_attr(not(lazyos_tests), allow(dead_code))]
pub fn over_bound() -> u64 {
    OVER.load(Ordering::Relaxed)
}

/// Test hook: forget every maximum.
#[cfg(lazyos_tests)]
pub fn reset() {
    for slot in MAX_NATIVE
        .iter()
        .chain(MAX_LINUX.iter())
        .chain(MAX_WASI.iter())
    {
        slot.store(0, Ordering::Relaxed);
    }
    MAX_KERNEL.store(0, Ordering::Relaxed);
    OVER.store(0, Ordering::Relaxed);
}
