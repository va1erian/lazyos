//! The boot CPU's local APIC timer when it is the tick: one timer that
//! serves both the 100 Hz tick and the nearest task deadline.
//!
//! With the PIT as the tick, the idle APIC timer is the deadline timer
//! (`event_timer`). Where the PIT is gated (most Intel PCs since about 2019)
//! the APIC timer *is* the tick, and a periodic tick leaves no timer for
//! deadlines: every short sleep, lock park and polled disk wait rounded up
//! to 10 ms (docs/perf/sweep-2026-12-06/scheduler.md, finding 1). Here the
//! timer is armed once at a time for `min(next tick boundary, next
//! deadline)`, in TSC cycles:
//!
//! * **TSC-deadline mode** (`IA32_TSC_DEADLINE`) when CPUID.01H:ECX[24]
//!   reports it and the TSC is invariant (CPUID.80000007H:EDX[8]), so the
//!   TSC is the clock the deadline counts in, unless the part is on Linux's
//!   list of TSC-deadline errata with older microcode ([`tsc_deadline_usable`]);
//! * **one-shot mode** otherwise, the TSC distance converted to divided APIC
//!   counts with the boot calibration.
//!
//! Which handler an expiry reaches is the LVT vector it was armed with: the
//! tick vector (`lapic::TIMER_VECTOR`, the scheduler's tick gate, so CPU
//! charging, the quantum and `TICKS` see exactly one entry per period as
//! before) for a tick boundary, `event_timer::VECTOR` for an earlier
//! deadline (expiry and a preemption point, never a tick). Tick boundaries
//! follow an absolute TSC schedule (`NEXT_TICK += period`), so handler
//! latency never stretches the period; a boundary missed with interrupts off
//! is skipped here and caught up by `clock::periods_since_last` as before.
//!
//! Every path that consumes an expiry re-arms the timer: the tick's
//! `timer::end_of_tick` ([`on_tick`], in `schedule` and in an interrupt
//! window alike), the deadline handler ([`deadline_fired`], before its own
//! masked/window early return) and unmasking the tick ([`unmasked`]: an
//! expiry while the LVT is masked is consumed silently). Everything here
//! runs on the boot CPU with interrupts off and takes no lock (it is called
//! from window-safe handlers); the state is the boot CPU's alone, so plain
//! atomics suffice. APs keep their own periodic tick and forward earlier
//! deadlines to this CPU (`event_timer::forward`): the timer queue is one
//! machine-wide queue.

use core::sync::atomic::{AtomicU64, AtomicU8, Ordering};

use super::lapic;

/// What the boot CPU's APIC timer does when it is the tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// A plain periodic tick, no deadline timer (`LAZYOS_EVENT_TIMER=0`, an
    /// uncalibrated TSC, or the PIT is the tick).
    Periodic,
    /// Tick and deadlines through `IA32_TSC_DEADLINE`.
    TscDeadline,
    /// Tick and deadlines through one-shot countdowns.
    OneShot,
}

impl Mode {
    fn code(self) -> u8 {
        match self {
            Mode::Periodic => 0,
            Mode::TscDeadline => 1,
            Mode::OneShot => 2,
        }
    }

    fn from_code(code: u8) -> Mode {
        match code {
            1 => Mode::TscDeadline,
            2 => Mode::OneShot,
            _ => Mode::Periodic,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Mode::Periodic => "periodic",
            Mode::TscDeadline => "tsc-deadline",
            Mode::OneShot => "one-shot",
        }
    }
}

static MODE: AtomicU8 = AtomicU8::new(0);
/// TSC cycles per tick.
static PERIOD: AtomicU64 = AtomicU64::new(0);
/// Divided APIC timer counts per second (one-shot conversion).
static APIC_RATE: AtomicU64 = AtomicU64::new(0);
/// TSC of the next tick boundary.
static NEXT_TICK: AtomicU64 = AtomicU64::new(u64::MAX);
/// TSC of the pending deadline; `u64::MAX` for none.
static DEADLINE: AtomicU64 = AtomicU64::new(u64::MAX);
/// TSC the hardware is armed for (`u64::MAX`: unknown, re-arm).
static ARMED_AT: AtomicU64 = AtomicU64::new(u64::MAX);
/// The vector the LVT carries now.
static ARMED_VECTOR: AtomicU8 = AtomicU8::new(0);

#[inline]
fn rdtsc() -> u64 {
    // SAFETY: `rdtsc` reads a CPU counter; no memory or privilege effects.
    unsafe { core::arch::x86_64::_rdtsc() }
}

/// The mode in force.
pub fn mode() -> Mode {
    Mode::from_code(MODE.load(Ordering::Relaxed))
}

/// Whether the APIC tick also serves deadlines.
pub fn active() -> bool {
    mode() != Mode::Periodic
}

/// CPUID.01H:ECX[24]: the APIC timer has TSC-deadline mode.
pub fn tsc_deadline_supported() -> bool {
    core::arch::x86_64::__cpuid(1).ecx & (1 << 24) != 0
}

/// Whether the merged tick may use TSC-deadline mode: CPUID reports it and
/// the CPU is not on Linux's list of parts whose deadline timer is broken
/// below a microcode revision (`timer_cal::deadline_erratum`; Haswell to
/// Kaby Lake). Under a hypervisor the timer is emulated and the microcode
/// is the host's, so the list is not consulted (as Linux does).
pub fn tsc_deadline_usable() -> bool {
    use core::arch::x86_64::__cpuid;
    if !tsc_deadline_supported() {
        return false;
    }
    let leaf1 = __cpuid(1);
    if leaf1.ecx & (1 << 31) != 0 {
        return true;
    }
    let leaf0 = __cpuid(0);
    let intel = (leaf0.ebx, leaf0.edx, leaf0.ecx) == (0x756E_6547, 0x4965_6E69, 0x6C65_746E);
    let sig = leaf1.eax;
    let family = (sig >> 8) & 0xF;
    if !intel || family != 6 {
        return true;
    }
    let model = ((sig >> 4) & 0xF) | (((sig >> 16) & 0xF) << 4);
    let stepping = sig & 0xF;
    let microcode = microcode_revision();
    match super::timer_cal::deadline_erratum(intel, family, model, stepping, microcode) {
        None => true,
        Some(minimum) => {
            crate::serial_println!(
                "timer: TSC-deadline off: model {model:#x} stepping {stepping} microcode {microcode:#x} < {minimum:#x} (erratum); one-shot instead"
            );
            false
        }
    }
}

/// The running microcode revision (Intel family 6): `IA32_BIOS_SIGN_ID`
/// (MSR 0x8B) after writing 0 to it and executing CPUID leaf 1 (SDM 9.11.7).
fn microcode_revision() -> u32 {
    const IA32_BIOS_SIGN_ID: u32 = 0x8B;
    super::msr::write(IA32_BIOS_SIGN_ID, 0);
    let _ = core::arch::x86_64::__cpuid(1);
    (super::msr::read(IA32_BIOS_SIGN_ID) >> 32) as u32
}

/// CPUID.80000007H:EDX[8]: the TSC runs at a constant rate in every
/// P-, C- and T-state.
pub fn invariant_tsc() -> bool {
    use core::arch::x86_64::__cpuid;
    __cpuid(0x8000_0000).eax >= 0x8000_0007 && __cpuid(0x8000_0007).edx & (1 << 8) != 0
}

/// The mode for an APIC tick. `switch` is `LAZYOS_EVENT_TIMER`: `0` keeps
/// the periodic tick without a deadline timer, `oneshot` refuses
/// TSC-deadline mode (to test the fallback on a CPU that has it).
pub fn choose(tsc_deadline: bool, invariant: bool, calibrated: bool, switch: &str) -> Mode {
    match switch {
        "0" => Mode::Periodic,
        _ if !calibrated => Mode::Periodic,
        "oneshot" => Mode::OneShot,
        _ if tsc_deadline && invariant => Mode::TscDeadline,
        _ => Mode::OneShot,
    }
}

/// Divided APIC counts for `cycles` TSC cycles, at least 1 and within the
/// counter (a longer wait fires early and is re-armed for the rest).
pub fn counts_for_cycles(cycles: u64, apic_rate: u64, tsc_hz: u64) -> u32 {
    let counts = u128::from(cycles) * u128::from(apic_rate) / u128::from(tsc_hz.max(1));
    counts.clamp(1, u128::from(u32::MAX)) as u32
}

/// The tick boundary after the one at `next` that `now` reached: one period
/// on, or the first boundary past `now` when several were missed.
pub fn following_boundary(next: u64, now: u64, period: u64) -> u64 {
    let period = period.max(1);
    let after = next.saturating_add(period);
    if after > now {
        return after;
    }
    let behind = (now - after) / period + 1;
    after.saturating_add(behind.saturating_mul(period))
}

/// Start the merged timer in `mode` (not `Periodic`): the first tick one
/// period from now. Boot CPU, once, interrupts off, the TSC calibrated
/// (`period` cycles per tick) and the APIC timer counting `apic_rate`
/// divided counts per second.
pub fn start(mode: Mode, period: u64, apic_rate: u64) {
    PERIOD.store(period, Ordering::Relaxed);
    APIC_RATE.store(apic_rate, Ordering::Relaxed);
    MODE.store(mode.code(), Ordering::Relaxed);
    DEADLINE.store(u64::MAX, Ordering::Relaxed);
    set_lvt(lapic::TIMER_VECTOR);
    // Unmasked, as `lapic::start_periodic` leaves the periodic tick.
    lapic::set_timer_masked(false);
    NEXT_TICK.store(rdtsc().wrapping_add(period), Ordering::Relaxed);
    arm();
}

/// Program the LVT for `vector` in the current mode.
fn set_lvt(vector: u8) {
    lapic::set_timer_lvt(vector, mode() == Mode::TscDeadline);
    ARMED_VECTOR.store(vector, Ordering::Relaxed);
    ARMED_AT.store(u64::MAX, Ordering::Relaxed);
}

/// Arm the hardware for the earlier of the next tick boundary and the
/// pending deadline, on the vector that names which it is. Does nothing when
/// it is armed for exactly that already.
fn arm() {
    let mode = mode();
    if mode == Mode::Periodic {
        return;
    }
    let (next_tick, deadline) = (
        NEXT_TICK.load(Ordering::Relaxed),
        DEADLINE.load(Ordering::Relaxed),
    );
    let (target, vector) = if deadline < next_tick {
        (deadline, super::event_timer::VECTOR)
    } else {
        (next_tick, lapic::TIMER_VECTOR)
    };
    if ARMED_VECTOR.load(Ordering::Relaxed) != vector {
        set_lvt(vector);
    } else if ARMED_AT.load(Ordering::Relaxed) == target {
        return;
    }
    match mode {
        Mode::TscDeadline => lapic::set_tsc_deadline(target),
        _ => {
            let tsc_hz = PERIOD.load(Ordering::Relaxed) * super::timer_cal::HZ;
            let cycles = target.saturating_sub(rdtsc());
            lapic::set_initial_count(counts_for_cycles(
                cycles,
                APIC_RATE.load(Ordering::Relaxed),
                tsc_hz,
            ));
        }
    }
    ARMED_AT.store(target, Ordering::Relaxed);
}

/// A tick was taken (`timer::end_of_tick` on the boot CPU): move to the
/// next boundary and re-arm. A tick that arrives well before its boundary
/// (one latched before an unmask restarted the schedule) does not move it.
pub fn on_tick() {
    let period = PERIOD.load(Ordering::Relaxed);
    let (next, now) = (NEXT_TICK.load(Ordering::Relaxed), rdtsc());
    // One-shot countdowns may end a little early (the APIC/TSC calibration
    // error): an eighth of a period is the slack `clock::advance` allows.
    if now.saturating_add(period / 8) >= next {
        NEXT_TICK.store(following_boundary(next, now, period), Ordering::Relaxed);
    }
    ARMED_AT.store(u64::MAX, Ordering::Relaxed);
    arm();
}

/// Set (or clear, with `None`) the pending deadline, in TSC cycles, and
/// re-arm (`event_timer::program` on the boot CPU).
pub fn set_deadline(tsc: Option<u64>) {
    DEADLINE.store(tsc.unwrap_or(u64::MAX), Ordering::Relaxed);
    arm();
}

/// The deadline vector was taken (an expiry, or an AP's forwarded IPI):
/// drop the deadline if it has passed and re-arm for whatever is next, the
/// tick boundary at least. The hardware may be idle now, so it is armed
/// again even for the same target.
pub fn deadline_fired() {
    if DEADLINE.load(Ordering::Relaxed) <= rdtsc() {
        DEADLINE.store(u64::MAX, Ordering::Relaxed);
    }
    ARMED_AT.store(u64::MAX, Ordering::Relaxed);
    arm();
}

/// The tick was unmasked: whatever expired while the LVT was masked was
/// consumed, so re-arm. The schedule keeps its grid, as the periodic tick
/// kept counting under the mask: the next tick comes within one period
/// (moving the boundary to `now + period` on every unmask would starve the
/// tick of anything that masks and unmasks faster than 100 Hz).
pub fn unmasked() {
    if !active() {
        return;
    }
    let period = PERIOD.load(Ordering::Relaxed);
    let (next, now) = (NEXT_TICK.load(Ordering::Relaxed), rdtsc());
    if next <= now {
        NEXT_TICK.store(following_boundary(next, now, period), Ordering::Relaxed);
    }
    ARMED_AT.store(u64::MAX, Ordering::Relaxed);
    arm();
}

/// Record the timer-related CPU features on the boot log.
pub fn log_cpu_features() {
    use core::arch::x86_64::__cpuid;
    let max = __cpuid(0).eax;
    let arat = max >= 6 && __cpuid(6).eax & (1 << 2) != 0;
    crate::serial_println!(
        "timer: cpu x2apic={} tsc-deadline={} arat={} invariant-tsc={}",
        __cpuid(1).ecx & (1 << 21) != 0,
        tsc_deadline_supported(),
        arat,
        invariant_tsc()
    );
}

/// Test hook: the state the suite judges (next boundary, deadline, armed
/// target, vector).
#[cfg(lazyos_tests)]
pub fn state() -> (u64, u64, u64, u8) {
    (
        NEXT_TICK.load(Ordering::Relaxed),
        DEADLINE.load(Ordering::Relaxed),
        ARMED_AT.load(Ordering::Relaxed),
        ARMED_VECTOR.load(Ordering::Relaxed),
    )
}

/// Test hook: switch a running merged timer to `to` (`TscDeadline` only
/// where boot could pick it: CPUID and no erratum; never `Periodic`);
/// returns whether it switched. Boot CPU, interrupts off.
#[cfg(lazyos_tests)]
pub fn switch_mode_for_test(to: Mode) -> bool {
    let supported = match to {
        Mode::Periodic => false,
        Mode::TscDeadline => tsc_deadline_usable(),
        Mode::OneShot => true,
    };
    if !active() || !supported {
        return false;
    }
    MODE.store(to.code(), Ordering::Relaxed);
    set_lvt(ARMED_VECTOR.load(Ordering::Relaxed));
    arm();
    true
}
