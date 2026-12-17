//! The 8254 PIT as boot-time evidence: does channel 0 count, does its IRQ0
//! reach the 8259, and a channel-2 window to time another counter against.
//! Programming channel 0 as the 100 Hz tick is `pic::init`'s; choosing the
//! tick source is `arch::tick_source`'s.

use super::pic;
use super::refclock::{RefClock, Stopwatch};
use crate::arch::io::{inb, outb};
use crate::arch::timer_cal::{self, PitVerdict, PIT_HZ};

/// Length of the channel-2 window of [`count_window`].
const WINDOW_NS: u64 = 50_000_000;
/// PIT channel-2 count for [`WINDOW_NS`].
const PIT_WINDOW_COUNT: u16 = (PIT_HZ * WINDOW_NS / 1_000_000_000) as u16;
/// Spin bound for a wait on the PIT.
const SPINS: u64 = 50_000_000;
/// The IRQ0 check waits this long for the PIT's request to show in the IRR.
const IRQ_WINDOW_NS: u64 = 50_000_000;

/// Latch and read PIT channel 0's current count.
pub fn count() -> u16 {
    // SAFETY: the counter-latch command for channel 0 (0x00 to 0x43) and the
    // two data-port reads that follow change no counting state; the kernel
    // owns the PIT and interrupts are off during the boot probes.
    unsafe {
        outb(0x43, 0x00);
        let lo = inb(0x40);
        let hi = inb(0x40);
        u16::from_le_bytes([lo, hi])
    }
}

/// Result of [`probe`].
#[derive(Clone, Copy, Debug)]
pub struct PitProbe {
    pub verdict: PitVerdict,
    pub changes: u64,
    pub reads: u64,
    pub window_ns: Option<u64>,
    pub irq0: Option<bool>,
}

/// Probe PIT channel 0: does its count move, over a window timed by
/// `reference` (or a read count without one)? With `check_irq`, a moving PIT
/// must also raise IRQ0 in the PIC's request register within 50 ms. Run with
/// interrupts off (a serviced IRQ0 clears the request bit).
pub fn probe(reference: Option<RefClock>, check_irq: bool) -> PitProbe {
    let mut watch = reference.map(Stopwatch::start);
    let mut last = count();
    let (mut changes, mut reads, mut window_ns) = (0, 0, None);
    while reads < timer_cal::FROZEN_READS {
        reads += 1;
        let now = count();
        if now != last {
            changes += 1;
            last = now;
        }
        if let Some(watch) = watch.as_mut() {
            let ns = watch.elapsed_ns();
            window_ns = Some(ns);
            if ns >= timer_cal::FROZEN_WINDOW_NS {
                break;
            }
        }
        if changes >= 8 {
            break;
        }
    }
    let irq0 = match reference {
        Some(clock) if check_irq && changes > 0 => Some(irq0_requested(clock)),
        _ => None,
    };
    PitProbe {
        verdict: timer_cal::pit_verdict(changes, reads, window_ns, irq0),
        changes,
        reads,
        window_ns,
        irq0,
    }
}

/// Whether IRQ0 shows in the master PIC's request register within
/// [`IRQ_WINDOW_NS`] (five PIT periods).
fn irq0_requested(clock: RefClock) -> bool {
    let mut watch = Stopwatch::start(clock);
    for _ in 0..SPINS {
        if pic::requested(0) {
            return true;
        }
        if watch.elapsed_ns() >= IRQ_WINDOW_NS {
            return false;
        }
    }
    false
}

/// Sample `read` at the two ends of a [`WINDOW_NS`] channel-2 count. Returns
/// the two samples and the window's length in nanoseconds, or `None` when
/// the count never ran out.
///
/// # Safety
/// Interrupts off; takes PIT channel 2 and port 0x61 for the duration and
/// leaves the speaker off.
pub unsafe fn count_window<T>(read: impl Fn() -> T) -> Option<(T, T, u64)> {
    let gate = inb(0x61);
    outb(0x61, gate & !0x03);
    outb(0x43, 0xB0); // channel 2, lobyte/hibyte, mode 0
    outb(0x42, (PIT_WINDOW_COUNT & 0xFF) as u8);
    outb(0x42, (PIT_WINDOW_COUNT >> 8) as u8);
    let before = read();
    outb(0x61, (gate & !0x02) | 0x01);
    let done = (0..SPINS).any(|_| inb(0x61) & 0x20 != 0);
    let after = read();
    outb(0x61, gate);
    done.then_some((
        before,
        after,
        u64::from(PIT_WINDOW_COUNT) * 1_000_000_000 / PIT_HZ,
    ))
}
