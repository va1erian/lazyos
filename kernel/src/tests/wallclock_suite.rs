//! The wall clock (issue #368): calendar arithmetic, RTC register decoding
//! in every chip mode (the PC's, in `tests::x86::rtc_decode`), `clock_settime`
//! privilege and validation, and soaks over the pure conversions and the
//! live clock.

use super::*;
use crate::ipc::credentials::{self, Cred};
use crate::wallclock;

const SYS_CLOCK_SETTIME: u64 = 227;
const SYS_CLOCK_GETTIME: u64 = 228;
const CLOCK_REALTIME: u64 = 0;
const CLOCK_MONOTONIC: u64 = 1;

const EPERM: u64 = (-1i64) as u64;
const EINVAL: u64 = (-22i64) as u64;

/// 2026-01-01T00:00:00Z, cross-checked against `date -u -d @1767225600`.
pub(in crate::tests) const Y2026: i64 = 1_767_225_600;

fn become_root() -> Result<(), String> {
    task::register_kernel();
    task::harness::reset();
    task::harness::switch_current(task::KERNEL_TASK);
    credentials::set(task::current(), Cred::ROOT);
    Ok(())
}

fn realtime() -> (i64, i64) {
    let mut out = [0i64; 2];
    process::linux::dispatch_for_test(
        SYS_CLOCK_GETTIME,
        CLOCK_REALTIME,
        out.as_mut_ptr() as u64,
        0,
    );
    (out[0], out[1])
}

fn settime(clock: u64, sec: i64, nsec: i64) -> u64 {
    let ts = [sec, nsec];
    process::linux::dispatch_for_test(SYS_CLOCK_SETTIME, clock, ts.as_ptr() as u64, 0)
}

/// Known epoch anchors, leap-year rules, and a full day-by-day round trip.
pub fn civil_known_dates_and_leap_rules() -> Result<(), String> {
    check!(
        wallclock::days_from_civil(1970, 1, 1) == 0,
        "epoch is not day 0"
    );
    check!(
        wallclock::days_from_civil(2026, 1, 1) * 86_400 == Y2026,
        "2026-01-01 is {}",
        wallclock::days_from_civil(2026, 1, 1) * 86_400
    );
    // 2000 is a leap year (divisible by 400), 1900 and 2100 are not.
    check!(wallclock::days_in_month(2000, 2) == 29, "2000 not leap");
    check!(wallclock::days_in_month(1900, 2) == 28, "1900 leap");
    check!(wallclock::days_in_month(2100, 2) == 28, "2100 leap");
    check!(wallclock::days_in_month(2024, 2) == 29, "2024 not leap");
    // The day after Feb 28 2100 is Mar 1, not Feb 29.
    let feb28 = wallclock::days_from_civil(2100, 2, 28);
    check!(
        wallclock::civil_from_days(feb28 + 1) == (2100, 3, 1),
        "2100-02-28 + 1 day is {:?}",
        wallclock::civil_from_days(feb28 + 1)
    );
    Ok(())
}

/// Soak: every day from 1900 to 2200 converts to a civil date and back, and
/// consecutive days are consecutive.
pub fn civil_roundtrip_every_day() -> Result<(), String> {
    let start = wallclock::days_from_civil(1900, 1, 1);
    let end = wallclock::days_from_civil(2200, 12, 31);
    let mut previous = wallclock::civil_from_days(start - 1);
    for days in start..=end {
        let (y, m, d) = wallclock::civil_from_days(days);
        check!(
            wallclock::days_from_civil(y, m, d) == days,
            "day {days} round-trips to {y}-{m}-{d}"
        );
        check!(
            d >= 1 && d <= wallclock::days_in_month(y, m),
            "day {days} gave invalid {y}-{m}-{d}"
        );
        check!((y, m, d) > previous, "day {days} did not advance");
        previous = (y, m, d);
    }
    Ok(())
}

/// The live clock reports a plausible date (real RTC or the fallback) and
/// `CLOCK_MONOTONIC` is untouched by it.
pub fn wallclock_reads_sane_time() -> Result<(), String> {
    become_root()?;
    let (sec, nsec) = realtime();
    check!(sec >= Y2026 - 366 * 86_400, "realtime {sec} predates 2025");
    check!(
        (0..1_000_000_000).contains(&nsec),
        "nsec {nsec} out of range"
    );
    check!(
        wallclock::unix_secs() >= sec,
        "wallclock::unix_secs went backwards"
    );
    Ok(())
}

/// `clock_settime` moves realtime and the RTC, rejects bad input, and needs
/// `CAP_SYS_TIME`.
/// The original time is restored so later suites see a sane clock.
pub fn clock_settime_contract() -> Result<(), String> {
    become_root()?;
    let (orig, _) = realtime();
    let target = Y2026 + 400 * 86_400;

    check!(
        settime(CLOCK_REALTIME, target, 0) == 0,
        "root settime refused"
    );
    let (after, _) = realtime();
    check!(
        (target..target + 5).contains(&after),
        "realtime {after} after setting {target}"
    );
    // The step reaches the CMOS chip, so it survives a reboot (#407).
    if let Some(chip) = crate::platform::wall_clock() {
        check!(
            (target..target + 5).contains(&chip),
            "RTC reads {chip} after setting {target}"
        );
    }
    check!(
        settime(CLOCK_MONOTONIC, target, 0) == EINVAL,
        "monotonic was settable"
    );
    check!(
        settime(CLOCK_REALTIME, wallclock::MAX_SET_SECS, 0) == EINVAL
            && settime(CLOCK_REALTIME, i64::MAX, 0) == EINVAL,
        "seconds past the RTC range accepted"
    );
    check!(
        settime(CLOCK_REALTIME, -1, 0) == EINVAL,
        "negative seconds accepted"
    );
    check!(
        settime(CLOCK_REALTIME, 5, 1_000_000_000) == EINVAL,
        "nsec overflow accepted"
    );
    check!(
        settime(CLOCK_REALTIME, 5, -1) == EINVAL,
        "negative nsec accepted"
    );

    credentials::set(task::current(), Cred::new(1000, 100, 0, 0, 0));
    check!(
        settime(CLOCK_REALTIME, orig, 0) == EPERM,
        "unprivileged settime allowed"
    );
    check!(
        settime(CLOCK_MONOTONIC, orig, 0) == EPERM,
        "capability check must precede argument checks"
    );
    credentials::set(task::current(), Cred::ROOT);
    check!(
        settime(CLOCK_REALTIME, orig, 0) == 0,
        "restoring the clock failed"
    );
    Ok(())
}

/// Soak: realtime never runs backwards over a long read loop, and repeated
/// set/get cycles land where they were told to.
pub fn soak_clock_monotone_and_settable() -> Result<(), String> {
    become_root()?;
    let (orig, _) = realtime();
    let mut last = (0i64, 0i64);
    for i in 0..100_000 {
        let now = realtime();
        check!(
            now >= last,
            "realtime went back at read {i}: {last:?} -> {now:?}"
        );
        last = now;
    }
    for i in 0..500i64 {
        let target = Y2026 + i * 7919;
        check!(
            settime(CLOCK_REALTIME, target, 0) == 0,
            "settime {i} refused"
        );
        let (got, _) = realtime();
        check!(
            (target..target + 5).contains(&got),
            "cycle {i}: {got} vs {target}"
        );
    }
    check!(settime(CLOCK_REALTIME, orig, 0) == 0, "restore failed");
    Ok(())
}

/// The monotonic clock (`arch::time::monotonic_ns`): never decreasing,
/// always inside the current tick, finer than a tick when the TSC is
/// calibrated, and what `clock_gettime(CLOCK_MONOTONIC)` and
/// `clock_getres` report.
pub fn monotonic_clock_is_fine_and_bounded() -> Result<(), String> {
    use crate::arch::time;
    let period = 10_000_000u64;
    let mut previous = time::monotonic_ns();
    for round in 0..100_000u32 {
        let now = time::monotonic_ns();
        check!(now >= previous, "round {round}: {now} < {previous}");
        let ticks = task::ticks();
        check!(
            now < (ticks + 2) * period,
            "round {round}: {now} ns is past tick {ticks}"
        );
        previous = now;
    }
    // The interpolation itself (the live clock cannot move here: interrupts
    // are off in the harness, so the ticks stand still and the reading stays
    // capped inside the current tick).
    let per = 3_000_000u64;
    check!(time::interpolate(5, 0, per) == 5 * period, "whole ticks");
    check!(
        time::interpolate(5, per / 10, per) == 5 * period + period / 10,
        "a tenth of a period: {}",
        time::interpolate(5, per / 10, per)
    );
    check!(
        time::interpolate(5, 10 * per, per) < 6 * period,
        "the fraction escaped its tick"
    );
    check!(
        time::interpolate(5, per / 2, 0) == 5 * period,
        "uncalibrated"
    );
    let expected = if time::cycles_per_tick() == 0 {
        period
    } else {
        1
    };
    check!(
        time::resolution_ns() == expected,
        "resolution {}",
        time::resolution_ns()
    );
    let mut ts = [0i64; 2];
    process::linux::dispatch_for_test(
        SYS_CLOCK_GETTIME,
        CLOCK_MONOTONIC,
        ts.as_mut_ptr() as u64,
        0,
    );
    let read = ts[0] as u64 * 1_000_000_000 + ts[1] as u64;
    check!(
        (0..1_000_000_000).contains(&ts[1]) && read >= previous,
        "CLOCK_MONOTONIC read {ts:?} before {previous}"
    );
    let mut res = [0i64; 2];
    process::linux::dispatch_for_test(229, CLOCK_MONOTONIC, res.as_mut_ptr() as u64, 0);
    check!(
        res[0] == 0 && res[1] as u64 == time::resolution_ns(),
        "clock_getres {res:?}"
    );
    let mut tv = [0i64; 2];
    process::linux::dispatch_for_test(96, tv.as_mut_ptr() as u64, 0, 0);
    check!(
        (0..1_000_000).contains(&tv[1]) && tv[0] >= Y2026 - 366 * 86_400,
        "gettimeofday {tv:?}"
    );
    Ok(())
}

pub(super) const CASES: &[(&str, Test)] = &[
    (
        "wallclock_civil_known_dates",
        civil_known_dates_and_leap_rules,
    ),
    ("wallclock_soak_civil_roundtrip", civil_roundtrip_every_day),
    // The PC's CMOS clock registers (`tests::x86::rtc_decode`).
    #[cfg(target_arch = "x86_64")]
    (
        "wallclock_rtc_decode_modes",
        x86::rtc_decode::rtc_decode_modes,
    ),
    #[cfg(target_arch = "x86_64")]
    (
        "wallclock_rtc_decode_rejects_garbage",
        x86::rtc_decode::rtc_decode_rejects_garbage,
    ),
    #[cfg(target_arch = "x86_64")]
    (
        "wallclock_soak_rtc_encode_decode",
        x86::rtc_decode::rtc_encode_decode_roundtrip,
    ),
    ("wallclock_reads_sane_time", wallclock_reads_sane_time),
    ("wallclock_clock_settime_contract", clock_settime_contract),
    (
        "wallclock_soak_monotone_and_settable",
        soak_clock_monotone_and_settable,
    ),
    (
        "wallclock_monotonic_clock_is_fine_and_bounded",
        monotonic_clock_is_fine_and_bounded,
    ),
];
