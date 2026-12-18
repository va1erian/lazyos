//! The page's keyboard and mouse (stage WA3, docs/arch-abstraction-plan.md
//! 5.2: input from DOM events through a shared ring and a doorbell).
//!
//! The page turns DOM events into the bytes a PS/2 controller would hand
//! over, set-1 scancodes for a key and 4-byte IntelliMouse packets for the
//! buttons and the wheel (`tools/wasm/web/input.mjs`), writes them to
//! [`RING`] and rings its bell. The kernel takes them as a PC takes the
//! i8042's: the same decoders (`input::keyboard`, `input::mouse`) feed the
//! raw bus `inputd` reads, a bound compositor's queue and the terminal. The
//! pointer's position is the browser's, absolute, so it comes as one
//! record ([`POINTER`]) and reaches the bus as a tablet's would
//! (`ABS_MOTION`): relative packets would need the page to know where the
//! kernel's pointer is, and `inputd` accelerates them.
//!
//! **When.** A CPU takes the controller's interrupt; a Worker cannot be
//! interrupted, so the ring is drained where one would be taken: at the
//! tick (`tick_poll`), and when a Worker that sleeps for an interrupt is
//! woken by the bell (`arch::wasm::gates`). An idle machine therefore
//! answers a key at once, and a busy one within a tick. Nothing polls: a
//! sleeping Worker waits on the bell word with the tick as its timeout.
//!
//! **Trust.** The ring is the page's, written by code outside the kernel:
//! every index is reduced modulo its size, a head that claims more than the
//! ring holds (or less than nothing) is a loss whose slots are not read,
//! and a record of an unknown port or too wide a byte is counted and
//! dropped. A lost record (the page found the ring full, or the head is
//! not to be believed) may be a key release, so every held key is let go,
//! as the PS/2 path does after its FIFO overflowed; the page lets the
//! mouse buttons go itself, by sending them again.
//!
//! One consumer: drained only by the Worker holding the CPU (one at a time
//! until WA2d's parallel Workers, which must serialise it).

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// Records the ring holds: a power of two, a few seconds of fast input.
pub const SLOTS: usize = 1024;

/// A record's port (bits 24..32); its payload is bits 0..24: a byte for the
/// keyboard and the mouse, `x | y << 12` (pixels) for the pointer.
pub const KEYBOARD: u32 = 0;
pub const MOUSE: u32 = 1;
pub const POINTER: u32 = 2;

/// The lost word: a key was dropped (the page writes nothing more until
/// the kernel took it), or the page only waits for room.
pub const LOSS: u32 = 1;
pub const WAITS: u32 = 2;

/// The ring, as the page sees it: words of the kernel's memory.
#[repr(C)]
pub struct Ring {
    /// Records the page has written, ever (it writes the slot first).
    head: AtomicU32,
    /// Records the kernel has taken, ever.
    tail: AtomicU32,
    /// [`LOSS`] once the page dropped a key (the ring was full), or
    /// [`WAITS`] while it holds input that found no room; the kernel
    /// clears it after a drain and wakes the page waiting on it.
    lost: AtomicU32,
    /// Moved on by the page after each batch; sleepers wait on it.
    bell: AtomicU32,
    slots: [AtomicU32; SLOTS],
}

/// The one ring.
pub static RING: Ring = Ring {
    head: AtomicU32::new(0),
    tail: AtomicU32::new(0),
    lost: AtomicU32::new(0),
    bell: AtomicU32::new(0),
    slots: [const { AtomicU32::new(0) }; SLOTS],
};

/// Records taken, records refused (an unknown port) and losses seen, since
/// boot.
static TAKEN: AtomicU64 = AtomicU64::new(0);
static REFUSED: AtomicU64 = AtomicU64::new(0);
static LOSSES: AtomicU64 = AtomicU64::new(0);
/// Losses not yet told on the console.
static UNREPORTED: AtomicU64 = AtomicU64::new(0);

/// Tell the host where the ring is.
pub fn announce() {
    super::host::input_ring(&RING.head, SLOTS);
}

/// Whether records or a loss wait.
pub fn pending() -> bool {
    RING.head.load(Ordering::Acquire) != RING.tail.load(Ordering::Relaxed)
        || RING.lost.load(Ordering::Relaxed) != 0
}

/// Sleep this Worker for up to `ns`, or until the page rings the bell; at
/// once when records already wait.
pub fn sleep(ns: u64) {
    let seen = RING.bell.load(Ordering::Acquire);
    if pending() {
        return;
    }
    super::host::wait32(&RING.bell, seen, ns);
}

/// Records one drain takes at most: a full ring (1,024) in one stretch
/// with the mask closed is four of these; the rest wait for the next tick
/// or wake, as `pending` still says.
pub const BATCH: usize = 256;

/// Take up to [`BATCH`] waiting records and hand each byte to its decoder:
/// interrupt context, as the i8042's handler (the mask closed, outside an
/// interrupt window). Returns the records taken.
///
/// A loss is ordered among the records: the page writes nothing while the
/// lost word says [`LOSS`], so a head read after it is seen is where the
/// loss happened. What came before it is delivered (over as many drains
/// as it takes), then every key goes, and only then is the word cleared: a
/// key the page sends after the loss is never let go with the rest. A loss
/// the page tells after the head was read waits for the next drain, after
/// the records before it.
pub fn drain() -> usize {
    let tail = RING.tail.load(Ordering::Relaxed);
    let told = RING.lost.load(Ordering::Acquire);
    let head = RING.head.load(Ordering::Acquire);
    let waiting = head.wrapping_sub(tail) as usize;
    // A head more than a ring ahead (or behind the tail) was not written by
    // a page that waits for room: the slots hold nothing that can be
    // trusted as input, so none is read and the tail meets the head.
    let lie = waiting > SLOTS;
    let count = if lie { 0 } else { waiting.min(BATCH) };
    for step in 0..count {
        let at = tail.wrapping_add(step as u32) as usize % SLOTS;
        deliver(RING.slots[at].load(Ordering::Relaxed));
    }
    // The slots are the page's again only once they are read.
    let caught_up = lie || count == waiting;
    RING.tail.store(
        if lie {
            head
        } else {
            tail.wrapping_add(count as u32)
        },
        Ordering::Release,
    );
    TAKEN.fetch_add(count as u64, Ordering::Relaxed);
    if lie || (told == LOSS && caught_up) {
        lose();
    }
    // A page that waits is woken (a host call, so only then): it waits on
    // the word rather than polling for room. A loss is cleared only once
    // the records before it are delivered; one told after the load stays
    // for the next drain.
    if told != 0
        && (caught_up || told == WAITS)
        && RING
            .lost
            .compare_exchange(told, 0, Ordering::AcqRel, Ordering::Relaxed)
            .is_ok()
    {
        super::host::notify(&RING.lost);
    }
    report();
    count
}

/// Records were lost: whatever release they carried will never come, so
/// every held key goes, and the loss is told ([`report`]).
fn lose() {
    LOSSES.fetch_add(1, Ordering::Relaxed);
    UNREPORTED.fetch_add(1, Ordering::Relaxed);
    crate::input::keyboard::release_all_after_loss();
}

/// Say how many losses came since the last line, at most once a second
/// (a page that keeps losing is a line a second, not a flood), as the
/// i8042's `PS2:DROP`. This runs as an interrupt handler and the code it
/// stopped may hold the serial port's lock: the count then waits for a
/// later drain rather than risk a deadlock.
fn report() {
    /// The tick of the last line (none yet: the first goes out at once).
    static LAST: AtomicU64 = AtomicU64::new(u64::MAX);
    let unreported = UNREPORTED.load(Ordering::Relaxed);
    let now = crate::task::ticks();
    let last = LAST.load(Ordering::Relaxed);
    if unreported == 0 || (last != u64::MAX && now.saturating_sub(last) < 100) {
        return;
    }
    let total = LOSSES.load(Ordering::Relaxed);
    if crate::serial::try_print(format_args!(
        "WEB:INPUT:DROP losses={unreported} total={total}\n"
    )) {
        UNREPORTED.fetch_sub(unreported, Ordering::Relaxed);
        LAST.store(now, Ordering::Relaxed);
    }
}

/// Hand one record to its port's decoder.
fn deliver(record: u32) {
    let payload = record & 0x00ff_ffff;
    match (record >> 24, payload) {
        (KEYBOARD, 0..=0xff) => crate::input::keyboard::push_scancode(payload as u8),
        (MOUSE, 0..=0xff) => crate::input::mouse::push_byte(payload as u8),
        // Twelve bits each: out-of-screen values are clamped by `place`.
        (POINTER, _) => {
            crate::input::mouse::place((payload & 0xfff) as i32, (payload >> 12) as i32)
        }
        _ => {
            REFUSED.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// A record: `payload` (24 bits) on `port`.
#[cfg_attr(not(lazyos_tests), allow(dead_code))]
pub const fn record(port: u32, payload: u32) -> u32 {
    port << 24 | (payload & 0x00ff_ffff)
}

/// The page's side, for the suite: write `records` and ring the bell, as
/// `input.mjs` does; false (nothing written) when they do not fit, or
/// while a loss the kernel has not taken waits.
#[cfg(lazyos_tests)]
pub fn push_for_test(records: &[u32]) -> bool {
    let head = RING.head.load(Ordering::Relaxed);
    let tail = RING.tail.load(Ordering::Acquire);
    if RING.lost.load(Ordering::Acquire) == LOSS {
        return false;
    }
    if head.wrapping_sub(tail) as usize + records.len() > SLOTS {
        RING.lost.store(LOSS, Ordering::Release);
        return false;
    }
    for (step, record) in records.iter().enumerate() {
        let at = head.wrapping_add(step as u32) as usize % SLOTS;
        RING.slots[at].store(*record, Ordering::Relaxed);
    }
    RING.head
        .store(head.wrapping_add(records.len() as u32), Ordering::Release);
    RING.bell.fetch_add(1, Ordering::Release);
    true
}

/// Move the head by `by` without writing slots: a page that lies.
#[cfg(lazyos_tests)]
pub fn bump_head_for_test(by: u32) {
    RING.head.fetch_add(by, Ordering::Release);
}

/// The page's side, for the suite: set the lost word to `value`.
#[cfg(lazyos_tests)]
pub fn set_lost_for_test(value: u32) {
    RING.lost.store(value, Ordering::Release);
}

/// The lost word, for the suite.
#[cfg(lazyos_tests)]
pub fn lost_for_test() -> u32 {
    RING.lost.load(Ordering::Acquire)
}

/// `(taken, refused, losses)` since boot.
#[cfg(lazyos_tests)]
pub fn counts_for_test() -> (u64, u64, u64) {
    (
        TAKEN.load(Ordering::Relaxed),
        REFUSED.load(Ordering::Relaxed),
        LOSSES.load(Ordering::Relaxed),
    )
}
