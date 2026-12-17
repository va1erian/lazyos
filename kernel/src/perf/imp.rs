//! The recording side of `perf` (compiled only with cfg `lazyos_perf`).

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use super::hist::{cycles_to_ns, Samples, Summary};
use crate::arch::time::cycles as rdtsc;
use crate::task::{self, MAX_TASKS};

static IRQ_WAKE: Samples = Samples::new();
static INPUT_READ: Samples = Samples::new();
static INPUT_PRESENT: Samples = Samples::new();
static IRQOFF: Samples = Samples::new();
static IPC_RT: Samples = Samples::new();
static SLEEP_1MS: Samples = Samples::new();
static PRESENT: Samples = Samples::new();
/// Cycles a present of at least [`MPX_MIN_PIXELS`] pixels takes per million pixels, so the table's
/// microseconds read as "microseconds per megapixel": the cost of the framebuffer copy itself.
static PRESENT_MPX: Samples = Samples::new();
/// Smaller presents (a cursor) are mostly fixed cost and would drown the per-pixel figure.
const MPX_MIN_PIXELS: u64 = 64 * 1024;
static SCHED: Samples = Samples::new();
static WAKE_RUN: Samples = Samples::new();
/// How long one report took to print, and the `input_present` samples whose
/// interval contained a report: what the harness itself costs the input path.
static REPORT: Samples = Samples::new();
static INPUT_PRESENT_RPT: Samples = Samples::new();
/// From the xHCI interrupt behind a USB pointer record to the present.
static USB_INPUT_PRESENT: Samples = Samples::new();
/// The newest device interrupt posted to each task (consumed by a publish).
static IRQ_LAST: [AtomicU64; MAX_TASKS] = [const { AtomicU64::new(0) }; MAX_TASKS];
/// The interrupt stamp of the source batch being published (0: none).
static SOURCE_STAMP: AtomicU64 = AtomicU64::new(0);
/// The USB pointer pipeline: oldest record published, then read.
static USB_POINTER_PENDING: AtomicU64 = AtomicU64::new(0);
static USB_POINTER_READ: AtomicU64 = AtomicU64::new(0);
/// TSC at the end of the last report (0: none yet).
static LAST_REPORT_END: AtomicU64 = AtomicU64::new(0);

/// TSC of the interrupt whose consequences are running now (0: none).
static CHAIN: AtomicU64 = AtomicU64::new(0);
/// TSC of each device line's first unserviced raise.
static LINE_TSC: [AtomicU64; 64] = [const { AtomicU64::new(0) }; 64];
/// The chain stamp a woken task carries until it runs.
static WAKE_STAMP: [AtomicU64; MAX_TASKS] = [const { AtomicU64::new(0) }; MAX_TASKS];
/// When each task was last woken by another one (0: not waiting to run).
static WOKEN_AT: [AtomicU64; MAX_TASKS] = [const { AtomicU64::new(0) }; MAX_TASKS];

/// Oldest raw record not yet read by a consumer, and the oldest pointer
/// record read but not yet presented.
static INPUT_PENDING: AtomicU64 = AtomicU64::new(0);
static POINTER_PENDING: AtomicU64 = AtomicU64::new(0);
static POINTER_READ: AtomicU64 = AtomicU64::new(0);

/// Start of the open interrupts-off stretch (0: none), and which tasks are
/// inside a syscall.
static IRQOFF_START: AtomicU64 = AtomicU64::new(0);
static IN_SYSCALL: [AtomicBool; MAX_TASKS] = [const { AtomicBool::new(false) }; MAX_TASKS];
static SYSCALL_NR: AtomicU64 = AtomicU64::new(0);
static WORST_IRQOFF: AtomicU64 = AtomicU64::new(0);
static WORST_NR: AtomicU64 = AtomicU64::new(0);

/// Samples older than this are attribution mistakes (a stamp left on a slot
/// that died and was reused), not latencies: one second at any sane TSC rate
/// is far beyond it, so drop them.
const MAX_PLAUSIBLE_CYCLES: u64 = 1 << 34;

pub fn irq_entry() {
    CHAIN.store(rdtsc(), Ordering::Relaxed);
}

pub fn irq_exit() {
    CHAIN.store(0, Ordering::Relaxed);
}

pub fn line_raised(line: u8) {
    if let Some(stamp) = LINE_TSC.get(usize::from(line)) {
        let _ = stamp.compare_exchange(0, rdtsc(), Ordering::Relaxed, Ordering::Relaxed);
    }
}

pub fn lines_posting(raised: u64) {
    let mut oldest = 0u64;
    for (line, stamp) in LINE_TSC.iter().enumerate() {
        if raised & (1 << line) == 0 {
            continue;
        }
        let value = stamp.swap(0, Ordering::Relaxed);
        if value != 0 && (oldest == 0 || value < oldest) {
            oldest = value;
        }
    }
    CHAIN.store(oldest, Ordering::Relaxed);
}

pub fn on_wake(slot: usize, current: usize) {
    super::wakeups::woke(slot);
    if slot != current {
        super::runwait::LEDGER.ready(slot, rdtsc());
        if let Some(stamp) = WOKEN_AT.get(slot) {
            let _ = stamp.compare_exchange(0, rdtsc(), Ordering::Relaxed, Ordering::Relaxed);
        }
    }
    let chain = CHAIN.load(Ordering::Relaxed);
    if chain == 0 {
        return;
    }
    if slot == current {
        // Halted in its own wait loop: it runs as soon as the handler returns.
        record(&IRQ_WAKE, rdtsc().wrapping_sub(chain));
        return;
    }
    if let Some(stamp) = WAKE_STAMP.get(slot) {
        let _ = stamp.compare_exchange(0, chain, Ordering::Relaxed, Ordering::Relaxed);
    }
}

pub fn on_run(slot: usize, prev: usize, prev_runnable: bool) {
    super::wakeups::ran(slot);
    let now = rdtsc();
    super::runwait::LEDGER.run(slot, now);
    if prev != slot && prev_runnable {
        super::runwait::LEDGER.ready(prev, now);
    }
    if let Some(woken) = WOKEN_AT.get(slot) {
        let at = woken.swap(0, Ordering::Relaxed);
        if at != 0 {
            record(&WAKE_RUN, rdtsc().wrapping_sub(at));
        }
    }
    let Some(stamp) = WAKE_STAMP.get(slot) else {
        return;
    };
    let chain = stamp.swap(0, Ordering::Relaxed);
    if chain != 0 {
        record(&IRQ_WAKE, rdtsc().wrapping_sub(chain));
    }
}

/// The newest interrupt posted to `owner`: the claim's line stays masked
/// until the driver acknowledges, so between two of its looks there is one,
/// and a stale one (an event that published nothing) is overwritten.
pub fn irq_posted(owner: usize) {
    let chain = CHAIN.load(Ordering::Relaxed);
    if let (Some(last), true) = (IRQ_LAST.get(owner), chain != 0) {
        last.store(chain, Ordering::Relaxed);
    }
}

pub fn source_publishing(owner: usize) {
    let stamp = IRQ_LAST
        .get(owner)
        .map_or(0, |last| last.swap(0, Ordering::Relaxed));
    SOURCE_STAMP.store(stamp, Ordering::Relaxed);
}

pub fn source_published() {
    SOURCE_STAMP.store(0, Ordering::Relaxed);
}

pub fn input_published(pointer: bool) {
    LAST_INPUT_TICK.store(task::ticks(), Ordering::Relaxed);
    let now = rdtsc();
    let _ = INPUT_PENDING.compare_exchange(0, now, Ordering::Relaxed, Ordering::Relaxed);
    if pointer {
        let _ = POINTER_PENDING.compare_exchange(0, now, Ordering::Relaxed, Ordering::Relaxed);
        let irq = SOURCE_STAMP.load(Ordering::Relaxed);
        if irq != 0 {
            let _ =
                USB_POINTER_PENDING.compare_exchange(0, irq, Ordering::Relaxed, Ordering::Relaxed);
        }
    }
}

pub fn input_read(count: usize) {
    if count == 0 {
        return;
    }
    let published = INPUT_PENDING.swap(0, Ordering::Relaxed);
    if published != 0 {
        record(&INPUT_READ, rdtsc().wrapping_sub(published));
    }
    let pointer = POINTER_PENDING.swap(0, Ordering::Relaxed);
    if pointer != 0 {
        let _ = POINTER_READ.compare_exchange(0, pointer, Ordering::Relaxed, Ordering::Relaxed);
    }
    let usb = USB_POINTER_PENDING.swap(0, Ordering::Relaxed);
    if usb != 0 {
        let _ = USB_POINTER_READ.compare_exchange(0, usb, Ordering::Relaxed, Ordering::Relaxed);
    }
}

pub fn presented(started: u64, pixels: u64) {
    let cycles = rdtsc().wrapping_sub(started);
    record(&PRESENT, cycles);
    if pixels >= MPX_MIN_PIXELS {
        record(
            &PRESENT_MPX,
            (u128::from(cycles) * 1_000_000 / u128::from(pixels)) as u64,
        );
    }
    let usb = USB_POINTER_READ.swap(0, Ordering::Relaxed);
    if usb != 0 {
        record(&USB_INPUT_PRESENT, rdtsc().wrapping_sub(usb));
    }
    let pointer = POINTER_READ.swap(0, Ordering::Relaxed);
    if pointer != 0 {
        let cycles = rdtsc().wrapping_sub(pointer);
        record(&INPUT_PRESENT, cycles);
        if LAST_REPORT_END.load(Ordering::Relaxed) > pointer {
            record(&INPUT_PRESENT_RPT, cycles);
        }
    }
}

pub fn syscall_entry(nr: u64) {
    if let Some(flag) = IN_SYSCALL.get(task::current()) {
        flag.store(true, Ordering::Relaxed);
    }
    SYSCALL_NR.store(nr, Ordering::Relaxed);
    IRQOFF_START.store(rdtsc(), Ordering::Relaxed);
}

pub fn syscall_exit() {
    irqoff_pause();
    if let Some(flag) = IN_SYSCALL.get(task::current()) {
        flag.store(false, Ordering::Relaxed);
    }
}

pub fn irqoff_pause() {
    let start = IRQOFF_START.swap(0, Ordering::Relaxed);
    // Only a stretch the current task opened inside its own syscall counts: a
    // syscall that never returns (`exit` halting with interrupts on) leaves
    // its start behind, and the next pause elsewhere must not book that gap.
    let inside = IN_SYSCALL
        .get(task::current())
        .is_some_and(|flag| flag.load(Ordering::Relaxed));
    if start == 0 || !inside {
        return;
    }
    let cycles = rdtsc().wrapping_sub(start);
    if cycles > MAX_PLAUSIBLE_CYCLES {
        return;
    }
    IRQOFF.record(cycles);
    super::bysys::record(SYSCALL_NR.load(Ordering::Relaxed), cycles);
    if cycles > WORST_IRQOFF.load(Ordering::Relaxed) {
        WORST_IRQOFF.store(cycles, Ordering::Relaxed);
        WORST_NR.store(SYSCALL_NR.load(Ordering::Relaxed), Ordering::Relaxed);
    }
}

pub fn irqoff_resume() {
    let inside = IN_SYSCALL
        .get(task::current())
        .is_some_and(|flag| flag.load(Ordering::Relaxed));
    if inside {
        IRQOFF_START.store(rdtsc(), Ordering::Relaxed);
    }
}

pub fn sched_exit(started: u64) {
    record(&SCHED, rdtsc().wrapping_sub(started));
}

fn record(samples: &Samples, cycles: u64) {
    if cycles <= MAX_PLAUSIBLE_CYCLES {
        samples.record(cycles);
    }
}

/// Ticks between two reports.
const REPORT_TICKS: u64 = 200;
/// The in-kernel IPC benchmark runs once, this long after boot, so it does
/// not compete with service start-up.
const IPC_BENCH_TICK: u64 = 1500;
static NEXT_REPORT: AtomicU64 = AtomicU64::new(0);
static IPC_DONE: AtomicBool = AtomicBool::new(false);
/// The sleep benchmark runs once, after the IPC one.
const SLEEP_BENCH_TICK: u64 = 1700;
static SLEEP_DONE: AtomicBool = AtomicBool::new(false);
/// The cross-process benchmark starts once, after the sleep one.
const MSG_BENCH_TICK: u64 = 1900;
static MSG_DONE: AtomicBool = AtomicBool::new(false);
static REPORTED_WORST: AtomicU64 = AtomicU64::new(0);

/// A report waits until input has been quiet this long (ticks)...
const QUIET_TICKS: u64 = 20;
/// ...but never longer than this past its due time (ticks).
const MAX_DEFER_TICKS: u64 = 1000;
/// Tick of the newest raw input record.
static LAST_INPUT_TICK: AtomicU64 = AtomicU64::new(0);

/// Whether the report due at `due` should wait: printing it takes several
/// milliseconds of polled serial output (`PERF:report`), during which the
/// kernel task keeps the CPU, so a report in the middle of an input burst
/// lands in the very latencies it reports (`PERF:input_present_rpt`).
fn defer_report(now: u64, due: u64) -> bool {
    let quiet = now.saturating_sub(LAST_INPUT_TICK.load(Ordering::Relaxed)) >= QUIET_TICKS;
    !quiet && now < due + MAX_DEFER_TICKS
}

pub fn service() {
    let now = task::ticks();
    let due = NEXT_REPORT.load(Ordering::Relaxed);
    if now < due {
        return;
    }
    if now >= IPC_BENCH_TICK && !IPC_DONE.swap(true, Ordering::Relaxed) {
        super::ipcbench::run(|cycles| IPC_RT.record(cycles));
    }
    if now >= SLEEP_BENCH_TICK && !SLEEP_DONE.swap(true, Ordering::Relaxed) {
        super::sleepbench::run(|cycles| SLEEP_1MS.record(cycles));
    }
    if now >= MSG_BENCH_TICK && !MSG_DONE.swap(true, Ordering::Relaxed) {
        super::msgbench::start();
    }
    if due != 0 && defer_report(now, due) {
        return;
    }
    NEXT_REPORT.store(now + REPORT_TICKS, Ordering::Relaxed);
    let per_tick = crate::arch::time::cycles_per_tick();
    let started = rdtsc();
    for (name, samples) in [
        ("irq_wake", &IRQ_WAKE),
        ("input_read", &INPUT_READ),
        ("input_present", &INPUT_PRESENT),
        ("irqoff", &IRQOFF),
        ("ipc_rt", &IPC_RT),
        ("sleep_1ms", &SLEEP_1MS),
        ("present", &PRESENT),
        ("present_mpx", &PRESENT_MPX),
        ("sched", &SCHED),
        ("wake_run", &WAKE_RUN),
        ("report", &REPORT),
        ("input_present_rpt", &INPUT_PRESENT_RPT),
        ("usb_input_present", &USB_INPUT_PRESENT),
    ] {
        if !samples.changed() {
            continue;
        }
        samples.mark_reported();
        if let Some(summary) = samples.summary() {
            print(name, &summary, per_tick);
        }
    }
    super::wakeups::report(now);
    super::runwait::report(now, per_tick);
    if let Some(clock) = crate::arch::cpu::clock_interval() {
        let (mhz, c0, ms) = (clock.mhz, clock.busy_permille, clock.ms);
        line(format_args!(
            "PERF:clock:mhz={mhz} c0_permille={c0} ms={ms}
"
        ));
    }
    let worst = WORST_IRQOFF.load(Ordering::Relaxed);
    if worst != 0 && worst != REPORTED_WORST.swap(worst, Ordering::Relaxed) {
        let nr = WORST_NR.load(Ordering::Relaxed);
        line(format_args!(
            "PERF:irqoff_worst:us={} syscall={nr:#x}\n",
            Micros(cycles_to_ns(worst, per_tick))
        ));
    }
    entry_report(per_tick);
    if let Some(top) = super::bysys::take_changed() {
        line(format_args!(
            "PERF:irqoff_by_syscall:{}\n",
            BySyscall(top, per_tick)
        ));
    }
    let end = rdtsc();
    REPORT.record(end.wrapping_sub(started));
    LAST_REPORT_END.store(end, Ordering::Relaxed);
}

/// `nr=us` pairs, longest first: `0x1=812.4 0x8000000000000005=420.0 ...`.
struct BySyscall([(u64, u64); super::bysys::SHOWN], u64);

impl core::fmt::Display for BySyscall {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        for (index, &(nr, cycles)) in self.0.iter().enumerate() {
            if nr == super::bysys::EMPTY {
                break;
            }
            if index > 0 {
                f.write_str(" ")?;
            }
            write!(f, "{nr:#x}={}", Micros(cycles_to_ns(cycles, self.1)))?;
        }
        Ok(())
    }
}

fn print(name: &str, summary: &Summary, per_tick: u64) {
    let us = |cycles| Micros(cycles_to_ns(cycles, per_tick));
    line(format_args!(
        "PERF:{name}:n={} p50_us={} p90_us={} p99_us={} max_us={} mean_us={}\n",
        summary.count,
        us(summary.p50),
        us(summary.p90),
        us(summary.p99),
        us(summary.max),
        us(summary.mean),
    ));
}

/// Print with interrupts off: an interrupt handler that prints uses
/// `try_print`, and must find the port free rather than held by this task.
pub(super) fn line(args: core::fmt::Arguments) {
    crate::arch::irq::without(|| {
        crate::trace::emit_str(tracefmt::Channel::Perf, &alloc::fmt::format(args));
    });
}

/// Nanoseconds shown as microseconds with one decimal.
struct Micros(u64);

impl core::fmt::Display for Micros {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{}.{}", self.0 / 1000, (self.0 % 1000) / 100)
    }
}

/// The entry lock's contention since boot (S8.3), when it changed: the
/// number each later SMP stage is measured against. `cpus` is how many CPUs
/// run tasks; `kicks` the wakes placed on another CPU (`task::kick`) and
/// `kept` the syscall returns that held theirs for the partner grace,
/// `missed` the kept wakes that waited past it for a tick.
fn entry_report(per_tick: u64) {
    static REPORTED: AtomicU64 = AtomicU64::new(u64::MAX);
    let (waits, longest) = crate::sync::entry::contended();
    let (kicks, kept, missed) = crate::task::kick::counts();
    // Any of the counts moving is news: a sum changes when one does.
    let sum = waits
        .wrapping_add(kicks)
        .wrapping_add(kept)
        .wrapping_add(missed);
    if REPORTED.swap(sum, Ordering::Relaxed) == sum {
        return;
    }
    line(format_args!(
        "PERF:entry:waits={waits} longest_us={} cpus={} kicks={kicks} kept={kept} missed={missed}\n",
        Micros(cycles_to_ns(longest, per_tick)),
        crate::task::idle::scheduling_cpus()
    ));
}
