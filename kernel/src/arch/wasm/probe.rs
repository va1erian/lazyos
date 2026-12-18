//! The native stack a call into the kernel needs (stage WA2b). A program's
//! frames and the kernel's share the Worker's machine stack: a program that
//! recursed until that stack is nearly out, then called the kernel, would
//! have the engine's stack overflow land in kernel code mid-call, which
//! must stop the kernel. So the gate first spends [`RESERVE_FRAMES`] frames
//! of that stack and gives them back: an overflow there is the program's
//! (no kernel state touched yet) and ends it as its trap, and a call that
//! gets past it has room for the kernel's deepest path under it.
//!
//! The frames hold their words on the machine stack, not the kernel's
//! shadow stack in linear memory: each keeps [`WORDS`] values loaded before
//! its call live after it (the engine spills them), and nothing takes their
//! address.

use core::sync::atomic::{AtomicU64, Ordering};

/// Frames the probe goes down: in Node 24 about an eighth of a Worker's
/// machine stack (a program can recurse some 66,000 small frames deep;
/// 1024 probe frames cost it about 4,000). Chosen, not proven: the suite's
/// `wasm_program_deep_call_soak` sweeps a program's depth across the
/// engine's limit with a short call under it, and stops the kernel without
/// the probe; a deeper kernel path than any measured could still need more.
/// The price is these calls on every syscall a program makes.
const RESERVE_FRAMES: u32 = 2048;

/// Values each frame keeps live across its call.
const WORDS: usize = 16;

/// Words the probe reads: never written but by the probe's own sum, so the
/// engine cannot fold them away.
static SEED: [AtomicU64; WORDS] = [const { AtomicU64::new(0) }; WORDS];
/// Where each frame leaves its sum: a store, so no frame's work is dead.
static SINK: AtomicU64 = AtomicU64::new(0);
/// [`down`], called through this word: the compiler cannot see the
/// recursion, so it cannot turn it into a loop (which spends no stack).
static DOWN: fn(u32) -> u64 = down;

/// Spend the reserve and come back.
pub(super) fn reserve() {
    SINK.store(deeper()(RESERVE_FRAMES), Ordering::Relaxed);
}

/// One frame of the probe: `WORDS` values, live across the call below.
/// Plain locals, never an array: an array would sit in the kernel's
/// shadow stack (linear memory, the task's kernel stack), not the
/// machine's.
#[inline(never)]
fn down(depth: u32) -> u64 {
    if depth == 0 {
        return 0;
    }
    let load = |at: usize| SEED[at].load(Ordering::SeqCst);
    let (w0, w1, w2, w3) = (load(0), load(1), load(2), load(3));
    let (w4, w5, w6, w7) = (load(4), load(5), load(6), load(7));
    let (w8, w9, w10, w11) = (load(8), load(9), load(10), load(11));
    let (w12, w13, w14, w15) = (load(12), load(13), load(14), load(15));
    SINK.store(u64::from(depth), Ordering::Relaxed);
    let below = deeper()(depth - 1);
    let mix = |sum: u64, word: u64| sum.wrapping_add(word).rotate_left(1);
    let low = mix(mix(mix(mix(below, w0), w1), w2), w3);
    let low = mix(mix(mix(mix(low, w4), w5), w6), w7);
    let high = mix(mix(mix(mix(low, w8), w9), w10), w11);
    mix(mix(mix(mix(high, w12), w13), w14), w15)
}

/// [`DOWN`], read as the machine reads it.
fn deeper() -> fn(u32) -> u64 {
    // SAFETY: `DOWN` is a static, initialized, aligned and never written;
    // a volatile read of it is a plain load the compiler cannot fold.
    unsafe { core::ptr::read_volatile(&DOWN) }
}
