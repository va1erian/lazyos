//! S11 on WebAssembly: no port I/O, except a stand-in for the console UART
//! (COM1) so the kernel's serial path (`serial`, its probe and transmit
//! ring) runs unchanged: the transmit register goes to the host's console a
//! line at a time, the line status always says the transmitter is empty,
//! and the scratch register keeps what is written. `isa-debug-exit`'s port
//! ends the run, as QEMU's device does. Every other port reads absent.

use core::sync::atomic::{AtomicU8, Ordering};

/// Whether the machine has port I/O (for devices): no.
pub const AVAILABLE: bool = false;

/// COM1's base and the registers the stand-in answers.
const COM1: u16 = 0x3F8;
const LINE_STATUS: u16 = COM1 + 5;
const SCRATCH: u16 = COM1 + 7;
/// Line status: transmit holding register and transmitter empty.
const TX_EMPTY: u8 = 0x60;
/// `isa-debug-exit`'s port (`tests::debug_exit`).
const DEBUG_EXIT: u16 = 0xf4;

/// The scratch register's value.
static SCRATCH_VALUE: AtomicU8 = AtomicU8::new(0);

/// The console line being assembled from transmitted bytes.
mod line {
    use crate::sync::lock::Lock;

    /// Bytes held before a newline sends them (a longer line is sent in
    /// pieces of this size).
    const CAPACITY: usize = 512;

    struct Line {
        bytes: [u8; CAPACITY],
        len: usize,
    }

    static LINE: Lock<Line> = Lock::new(
        "wasm console line",
        Line {
            bytes: [0; CAPACITY],
            len: 0,
        },
    );

    /// Take one transmitted byte; a newline or a full line goes out.
    pub fn push(byte: u8) {
        PUSHING.store(true, core::sync::atomic::Ordering::Relaxed);
        push_locked(byte);
        PUSHING.store(false, core::sync::atomic::Ordering::Relaxed);
    }

    /// Set while [`push`] holds the line, so a panic there does not take
    /// the lock again to [`flush`].
    static PUSHING: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

    fn push_locked(byte: u8) {
        let mut line = LINE.lock();
        let len = line.len;
        line.bytes[len] = byte;
        line.len += 1;
        if byte == b'\n' || line.len == CAPACITY {
            crate::platform::host::write(&line.bytes[..line.len]);
            line.len = 0;
        }
    }

    /// Send what is held of an unfinished line (the run is ending).
    pub fn flush() {
        if PUSHING.load(core::sync::atomic::Ordering::Relaxed) {
            return;
        }
        let mut line = LINE.lock();
        if line.len > 0 {
            crate::platform::host::write(&line.bytes[..line.len]);
            line.len = 0;
        }
    }
}

/// Send the console's unfinished line, if any (the run is ending).
pub(super) fn flush_console() {
    line::flush();
}

/// Read a byte from `port`.
///
/// # Safety
///
/// As the PC's: the caller owns the port.
#[inline(always)]
pub unsafe fn inb(port: u16) -> u8 {
    match port {
        LINE_STATUS => TX_EMPTY,
        SCRATCH => SCRATCH_VALUE.load(Ordering::Relaxed),
        COM1..=SCRATCH => 0,
        _ => 0xff,
    }
}

/// Write a byte to `port`.
///
/// # Safety
///
/// As [`inb`].
#[inline(always)]
pub unsafe fn outb(port: u16, value: u8) {
    match port {
        COM1 => line::push(value),
        SCRATCH => SCRATCH_VALUE.store(value, Ordering::Relaxed),
        _ => {}
    }
}

/// Read a word from `port`: absent.
///
/// # Safety
///
/// As [`inb`].
#[inline(always)]
pub unsafe fn inw(_port: u16) -> u16 {
    u16::MAX
}

/// Write a word to `port`: dropped.
///
/// # Safety
///
/// As [`inb`].
#[inline(always)]
pub unsafe fn outw(_port: u16, _value: u16) {}

/// Read a dword from `port`: absent.
///
/// # Safety
///
/// As [`inb`].
#[inline(always)]
pub unsafe fn inl(_port: u16) -> u32 {
    u32::MAX
}

/// Write a dword to `port`: `isa-debug-exit` ends the run with QEMU's
/// verdict (`0x10` passed), anything else is dropped.
///
/// # Safety
///
/// As [`inb`].
#[inline(always)]
pub unsafe fn outl(port: u16, value: u32) {
    if port == DEBUG_EXIT {
        super::host::finish(u32::from(value != 0x10));
    }
}

/// A string read stopped by a fault.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Aborted;

/// Read `buf.len() / 2` words from `port` into `buf`: absent, all ones.
///
/// # Safety
///
/// As [`inb`].
#[inline(always)]
pub unsafe fn insw_bytes(_port: u16, buf: &mut [u8]) -> Result<(), Aborted> {
    buf.fill(0xff);
    Ok(())
}
