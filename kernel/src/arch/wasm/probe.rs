//! The native stack a call into the kernel needs (stage WA2b). A program's
//! frames and the kernel's share the Worker's machine stack: a program that
//! recursed until that stack is nearly out, then called the kernel, would
//! have the engine's stack overflow land in kernel code mid-call, which
//! must stop the kernel. So the gate first spends a reserve of frames of
//! that stack ([`frames`]) and gives them back: an overflow there is the
//! program's (no kernel state touched yet) and ends it as its trap, and a
//! call that gets past it has room for the kernel's deepest path under it.
//!
//! The frames hold their words on the machine stack, not the kernel's
//! shadow stack in linear memory: each keeps [`WORDS`] values loaded before
//! its call live after it (the engine spills them), and nothing takes their
//! address.

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// The host's reserve, read once (0: not yet).
static FRAMES: AtomicU32 = AtomicU32::new(0);

/// Frames the probe goes down on this host: the host says
/// (`stack_reserve`, `tools/wasm/host/kernel.mjs`), since its Workers'
/// machine stack is its own.
///
/// **Node: 2048.** Measured in Node 24 with the suite's
/// `wasm_program_deep_call_soak` (a Worker's machine stack is Node's
/// default 4 MiB): a program recurses about 63,000 small frames deep with
/// no reserve, 57,000 with 2048 frames and 51,000 with 4096, so the
/// reserve costs about a tenth of the stack, some 390 KiB (190 bytes a
/// frame). The kernel path the sweep calls at the stack's edge (`CLOCK`,
/// then an `sbrk` that grows the memory through the host) stops the
/// kernel with no reserve and passes with 16 frames (about 3 KiB), so the
/// reserve is over a hundred times the deepest path measured, and eight
/// times the kernel's whole shadow stack (`KSTACK_SIZE`): sized by margin,
/// not proven, as a deeper path than any measured could need more.
///
/// **A page: 512** (stage WA3). A page's Workers have less machine stack:
/// with 2048 frames `init` overflowed in Chrome. Swept in Chrome 159 with
/// the same soak while the page was typed at and the pointer moved for
/// the whole sweep, so the tick's input drain, bus publish and wake ran
/// in calls made at the stack's edge: the kernel stops with a reserve of
/// 1 frame and passes with 8 and every size up to 512, which is 64 times
/// the smallest that passed. It costs a quarter of a page's stack: a
/// program recurses about 6,000 frames deep, 8,000 with 128 or less.
/// Firefox 163, swept the same way, gives the same edge (1 frame stops
/// the kernel, 8 to 2048 pass) on a larger stack: about 9,000 frames with
/// 512, 11,000 with 128 or less. In both browsers the sweep's calls hit
/// the stack's very edge with reserves up to 128; from 256 up it never
/// did, so 512 rests on its margin over the 8 that was shown there. (Its overflow is an `InternalError`,
/// which the host reads as the program's trap: `host/program.mjs`.)
///
/// The price is these calls on every syscall a program makes.
fn frames() -> u32 {
    let known = FRAMES.load(Ordering::Relaxed);
    if known != 0 {
        return known;
    }
    let frames = crate::platform::host::stack_reserve().max(1);
    FRAMES.store(frames, Ordering::Relaxed);
    frames
}

/// Values each frame keeps live across its call.
const WORDS: usize = 16;

/// Words the probe reads before each call and mixes in after it: every
/// frame stores its sum into one of them, so the compiler cannot treat
/// them as constants and fold the loads away (with no store anywhere it
/// did, leaving frames that held nothing).
static SEED: [AtomicU64; WORDS] = [const { AtomicU64::new(0) }; WORDS];
/// [`down`], called through this word: the compiler cannot see the
/// recursion, so it cannot turn it into a loop (which spends no stack).
static DOWN: fn(u32) -> u64 = down;

/// Spend the reserve and come back.
pub(super) fn reserve() {
    // The frames' stores into `SEED` keep the call; its sum is not needed.
    let _ = deeper()(frames());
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
    let below = deeper()(depth - 1);
    let mix = |sum: u64, word: u64| sum.wrapping_add(word).rotate_left(1);
    let low = mix(mix(mix(mix(below, w0), w1), w2), w3);
    let low = mix(mix(mix(mix(low, w4), w5), w6), w7);
    let high = mix(mix(mix(mix(low, w8), w9), w10), w11);
    let sum = mix(mix(mix(mix(high, w12), w13), w14), w15);
    SEED[depth as usize % WORDS].store(sum, Ordering::Relaxed);
    sum
}

/// [`DOWN`], read as the machine reads it.
fn deeper() -> fn(u32) -> u64 {
    // SAFETY: `DOWN` is a static, initialized, aligned and never written;
    // a volatile read of it is a plain load the compiler cannot fold.
    unsafe { core::ptr::read_volatile(&DOWN) }
}
