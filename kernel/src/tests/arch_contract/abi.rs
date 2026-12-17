//! S8 and S9, the user ABI and the program image: what every
//! `(personality, cpu)` backend must agree with itself on. A register set and
//! a mask written into a Linux signal frame by `abi::encode` read back the
//! same through `abi::decode` (and a native frame through
//! `process::native::abi`), and the FP image through `fpstate_pointer`
//! and `read_fpstate`; a call `SA_RESTART` re-issues has a name; the image
//! check takes this CPU's ELF machine and refuses another. The cases build
//! their context with a constructor and its accessors, never a register.

use super::*;
use crate::arch::fpu::{self, FpState};
use crate::arch::psabi;
use crate::arch::trap::UserContext;
use crate::mem::layout::PAGE_SIZE;
use crate::process::linux::abi;
use crate::task::signal;
use crate::tests::signal_suite::fresh;

/// The handler's restorer a frame records.
const RESTORER: u64 = 0x0040_3000;

/// A context of distinct register values that resumes at `pc` on `sp`.
fn context(seed: u64, pc: u64, sp: u64) -> UserContext {
    let mut ctx = UserContext::pattern(seed);
    ctx.set_pc(pc);
    ctx.set_sp(sp);
    ctx
}

/// An FP image with a different value in every word of its state.
fn image(seed: u64) -> FpState {
    let mut image = fpu::capture(crate::task::current());
    for index in 0..fpu::state_size() / 8 {
        image.set_word(
            index,
            seed ^ (index as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15),
        );
    }
    image
}

/// Write `ctx`, the masks and `fp` as the frame for a handler below `top`,
/// then read all of it back through the backend; `Err` names what differs.
/// Only the mask `rt_sigreturn` restores is every CPU's: the handler's
/// `oldmask` is an x86 `sigcontext` field (checked in `tests/x86_64`).
fn round_trip(top: u64, ctx: &UserContext, masks: (u64, u64), fp: &FpState) -> Result<(), String> {
    let frame = signal::frame_base(top).ok_or("no room for the frame")?;
    let fp_addr = signal::fp_state_below(top).ok_or("no room for the FP image")?;
    abi::encode(frame, fp_addr, ctx, RESTORER, masks, fp);
    let (read, mask) = abi::decode(frame).ok_or("the frame is unreadable")?;
    check!(
        read == *ctx,
        "registers came back as {read:?}, wrote {ctx:?}"
    );
    check!(
        mask == masks.1,
        "mask came back as {mask:#x}, wrote {:#x}",
        masks.1
    );
    let pointer = abi::fpstate_pointer(frame).ok_or("the FP pointer is unreadable")?;
    check!(
        pointer == fp_addr,
        "the frame points at {pointer:#x}, the image is at {fp_addr:#x}"
    );
    let back = abi::read_fpstate(pointer).ok_or("the FP image was refused")?;
    check!(back.same_state(fp), "the FP image came back changed");
    Ok(())
}

/// One frame written and read back, with every register distinct.
pub fn frame_round_trips() -> Result<(), String> {
    fresh()?;
    let stack = UserStack::new()?;
    let top = stack.top();
    let ctx = context(0x5a00, 0x0040_1000, top - 0x80);
    round_trip(top, &ctx, (0x0123_4567, 0x89ab_cdef), &image(0x77))?;
    signal::harness::reset();
    Ok(())
}

/// A native frame (`process::native::abi`) below `top` reads back as the
/// context and signal written, and returns to the interrupted instruction.
fn native_round_trip(top: u64, ctx: &UserContext, sig: u8) -> Result<(), String> {
    let built = signal::build_native_frame(top, ctx, sig).ok_or("no room for the native frame")?;
    let (read, back) = signal::parse_native_frame(built.sp);
    check!(
        read == *ctx,
        "registers came back as {read:?}, wrote {ctx:?}"
    );
    check!(back == sig, "signal came back as {back}, wrote {sig}");
    check!(
        built.ret == ctx.pc() && built.sp < top,
        "a native frame at {:#x} returns to {:#x}",
        built.sp,
        built.ret
    );
    Ok(())
}

/// One native frame written and read back, with every register distinct.
pub fn native_frame_round_trips() -> Result<(), String> {
    fresh()?;
    let stack = UserStack::new()?;
    let top = stack.top();
    native_round_trip(
        top,
        &context(0x6b00, 0x0040_1000, top - 0x80),
        signal::SIGUSR1,
    )?;
    signal::harness::reset();
    Ok(())
}

/// Soak: native frames of many register sets and signals, at stack tops of
/// every alignment, all read back as written.
pub fn native_soak() -> Result<(), String> {
    const ROUNDS: u64 = 5000;
    fresh()?;
    let stack = UserStack::new()?;
    let mut seed = 0x853c_49e6_748f_ea9b_u64;
    for round in 0..ROUNDS {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let top = stack.top() - (round % 64);
        let ctx = context(seed, 0x0040_0000 + round * 4, top - 0x100);
        native_round_trip(top, &ctx, (seed % 64) as u8 + 1)
            .map_err(|e| format!("round {round}: {e}"))?;
    }
    signal::harness::reset();
    Ok(())
}

/// Every call `SA_RESTART` may re-issue is one the backend can name.
pub fn restartable_calls_are_named() -> Result<(), String> {
    for nr in 0..1024 {
        check!(
            !abi::restartable(nr) || abi::syscall_name(nr) != "unknown",
            "call {nr} is restartable but has no name"
        );
    }
    Ok(())
}

/// `image::validate` takes a program for this CPU and refuses one for
/// another machine with the loader's reason.
pub fn image_checks_the_machine() -> Result<(), String> {
    use crate::tests::loader_suite::{build_elf_with, Ph, PF_R, PF_X};
    let entry = 0x40_0000;
    let mut elf = build_elf_with(entry, &[Ph::new(entry, 0x10, PAGE_SIZE, PF_R | PF_X)], 16);
    elf[18..20].copy_from_slice(&psabi::ELF_MACHINE.to_le_bytes());
    let headers =
        process::image::validate(&elf).map_err(|e| format!("own machine refused: {e}"))?;
    check!(headers.entry() == entry, "entry is {:#x}", headers.entry());
    elf[18..20].copy_from_slice(&(psabi::ELF_MACHINE ^ 1).to_le_bytes());
    let result = process::image::validate(&elf).map(|_| ());
    check!(
        result == Err(psabi::FOREIGN_ELF),
        "another machine gave {result:?}"
    );
    Ok(())
}

/// Soak: frames of many register sets, masks and FP images, at stack tops
/// of every alignment, all read back as written.
pub fn soak() -> Result<(), String> {
    const ROUNDS: u64 = 2000;
    fresh()?;
    let stack = UserStack::new()?;
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    for round in 0..ROUNDS {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let top = stack.top() - (round % 64);
        let ctx = context(seed, 0x0040_0000 + round * 4, top - 0x100);
        round_trip(top, &ctx, (seed, seed.rotate_left(17)), &image(seed >> 3))
            .map_err(|e| format!("round {round}: {e}"))?;
    }
    signal::harness::reset();
    Ok(())
}
