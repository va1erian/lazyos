//! The spike's program module: what a task runs in its own linear memory.
//! It reaches the kernel only through the `lazyos.syscall` import. Each
//! `run` mode is one measurement or one victim for the kill cases.

#![no_std]

use core::ptr::addr_of_mut;

#[link(wasm_import_module = "lazyos")]
extern "C" {
    /// The kernel instance's export, wired in directly.
    fn syscall(nr: u32, a1: u64, a2: u64, a3: u64) -> i64;
    /// The same call routed through a JavaScript function, for comparison.
    fn syscall_js(nr: u32, a1: u64, a2: u64, a3: u64) -> i64;
}

#[link(wasm_import_module = "host")]
extern "C" {
    /// Milliseconds on a clock all Workers share.
    fn now() -> f64;
}

const NOP: u32 = 0;
const NOP_NOLOCK: u32 = 1;
const SEND: u32 = 2;
const RECV: u32 = 3;
const COPY_IN: u32 = 4;
const COPY_OUT: u32 = 5;
const PRESENT: u32 = 6;
const KILL: u32 = 7;
const GETTID: u32 = 8;
const COMPOSE: u32 = 9;
const SUM: u32 = 10;

/// Room for a 2560x1440 surface at four bytes a pixel.
const FRAME_BYTES: usize = 2560 * 1440 * 4;
static mut FRAME: [u8; FRAME_BYTES] = [0; FRAME_BYTES];
/// One timing per batch, read by the host through [`samples`].
const SAMPLES: usize = 4096;
static mut SAMPLE: [f64; SAMPLES] = [0.0; SAMPLES];

fn sys(nr: u32, a1: u64, a2: u64, a3: u64) -> i64 {
    // SAFETY: the kernel validates every argument it treats as an address.
    unsafe { syscall(nr, a1, a2, a3) }
}

fn clock() -> f64 {
    // SAFETY: plain host import.
    unsafe { now() }
}

fn frame() -> u64 {
    addr_of_mut!(FRAME) as u64
}

/// Address of the batch timings, for the host.
#[no_mangle]
pub extern "C" fn samples() -> u32 {
    addr_of_mut!(SAMPLE) as u32
}

/// Run `batches` batches of `per` calls of `body`; record nanoseconds per
/// call for each batch and return the number of batches recorded.
fn measure(batches: u32, per: u32, mut body: impl FnMut(u32)) -> f64 {
    let batches = batches.min(SAMPLES as u32);
    for b in 0..batches {
        let start = clock();
        for i in 0..per {
            body(i);
        }
        let ns = (clock() - start) * 1e6 / per as f64;
        // SAFETY: `b < SAMPLES`, and only this thread touches the buffer.
        unsafe { (*addr_of_mut!(SAMPLE))[b as usize] = ns };
    }
    batches as f64
}

fn geometry(x: u64, y: u64, w: u64, h: u64) -> u64 {
    x | y << 16 | w << 32 | h << 48
}

/// One mode per measurement. `a` and `b` are mode arguments.
#[no_mangle]
pub extern "C" fn run(mode: u32, batches: u32, per: u32, a: u32, b: u32) -> f64 {
    match mode {
        // The gate: direct, through JavaScript, and without the entry lock.
        0 => measure(batches, per, |_| {
            sys(NOP, 0, 0, 0);
        }),
        1 => measure(batches, per, |_| {
            // SAFETY: as `sys`.
            unsafe { syscall_js(NOP, 0, 0, 0) };
        }),
        2 => measure(batches, per, |_| {
            sys(NOP_NOLOCK, 0, 0, 0);
        }),
        // Round trip with a server task blocked in a receive: send on
        // channel `a`, block on channel `b`.
        3 => measure(batches, per, |i| {
            sys(SEND, a as u64, i as u64, 0);
            sys(RECV, b as u64, 0, 0);
        }),
        // The server of mode 3.
        4 => loop {
            let v = sys(RECV, a as u64, 0, 0);
            if v < 0 {
                return v as f64;
            }
            sys(SEND, b as u64, v as u64, 0);
        },
        // Copies of `a` bytes; `b` selects the JavaScript path.
        5 => measure(batches, per, |_| {
            sys(COPY_IN, frame(), a as u64, b as u64);
        }),
        6 => measure(batches, per, |_| {
            sys(COPY_OUT, frame(), a as u64, b as u64);
        }),
        // Present a `a` x `b` rectangle of a surface that wide.
        7 => measure(batches, per, |_| {
            sys(
                PRESENT,
                frame(),
                a as u64 * 4,
                geometry(0, 0, a as u64, b as u64),
            );
        }),
        // Present a 400x300 damage rectangle inside an `a` x `b` surface.
        8 => measure(batches, per, |_| {
            sys(PRESENT, frame(), a as u64 * 4, geometry(100, 100, 400, 300));
        }),
        // The in-kernel compositor copy of `a` bytes.
        9 => measure(batches, per, |_| {
            sys(COMPOSE, a as u64, 0, 0);
        }),
        // Victims: spin in the program, block in a receive, loop on syscalls.
        10 => loop {
            core::hint::spin_loop();
        },
        11 => sys(RECV, a as u64, 0, 0) as f64,
        12 => loop {
            sys(NOP, 0, 0, 0);
        },
        // Kill task `a`; returns what state the kernel caught it in.
        13 => sys(KILL, a as u64, 0, 0) as f64,
        14 => sys(GETTID, 0, 0, 0) as f64,
        // A copy that runs past the end of this memory must be refused.
        15 => sys(COPY_IN, u32::MAX as u64 - 8, 64, 0) as f64,
        // Present a known pattern and have the kernel sum what arrived.
        16 => {
            // SAFETY: only this thread touches the buffer.
            let buf = unsafe { &mut *addr_of_mut!(FRAME) };
            for (i, byte) in buf.iter_mut().take(4096).enumerate() {
                *byte = (i % 251) as u8;
            }
            sys(PRESENT, frame(), 64 * 4, geometry(0, 0, 64, 16));
            sys(SUM, 4096, 0, 0) as f64
        }
        // Kill tasks `a` to `b` inclusive; returns how many were alive.
        17 => (a..=b).filter(|&t| sys(KILL, t as u64, 0, 0) > 0).count() as f64,
        _ => -1.0,
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    core::arch::wasm32::unreachable()
}
