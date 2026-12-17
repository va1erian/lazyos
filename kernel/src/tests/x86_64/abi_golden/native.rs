//! The native x86-64 signal frame, word by word (stage A8 moved its encoder
//! into `process::native::abi`): `old_rip`, `old_rsp`, `old_rflags`, the
//! signal number, then `r15 r14 r13 r12 r11 r10 r9 r8 rbp rdi rsi rdx rcx
//! rbx rax`, in a 20-word (160-byte) reservation below the 128-byte red
//! zone, `old_rip` at the handler's `rsp` with `rsp + 8` 16-aligned (a bare
//! `ret` returns to the interrupted instruction). Offsets are written here
//! as literals, so moving the encoder is provably a move.

use super::{fill_sentinel, Expected};
use crate::arch::trap::UserContext;
use crate::task::signal;
use crate::tests::signal_suite::fresh;
use crate::tests::*;

/// The x86-64 System V red zone below the interrupted `rsp`.
const RED_ZONE: u64 = 128;
/// The reservation: 20 words, of which the first 19 are written.
const FRAME_SIZE: u64 = 160;

/// Where the frame goes below `top`, from first principles.
fn placement(top: u64) -> u64 {
    ((top - RED_ZONE - FRAME_SIZE - 8) & !15) + 8
}

/// What the frame for `regs` and `sig` must look like, from it to `top`.
fn expected(top: u64, regs: &UserContext, sig: u8) -> Expected {
    let frame = placement(top);
    let mut want = Expected::new(frame, (top - frame) as usize);
    let r = regs.abi_registers();
    let words = [
        r.rip,
        r.rsp,
        r.rflags,
        u64::from(sig),
        r.r15,
        r.r14,
        r.r13,
        r.r12,
        r.r11,
        r.r10,
        r.r9,
        r.r8,
        r.rbp,
        r.rdi,
        r.rsi,
        r.rdx,
        r.rcx,
        r.rbx,
        r.rax,
    ];
    for (index, value) in words.iter().enumerate() {
        want.u64(frame + 8 * index as u64, *value);
    }
    want
}

/// The frame for every signal number's low and high ends, byte by byte, and
/// nothing written past it.
pub fn layout() -> Result<(), String> {
    fresh()?;
    let stack = UserStack::new()?;
    for (skew, sig) in [(0u64, signal::SIGTERM), (5, signal::SIGUSR1), (13, 64)] {
        let top = stack.top() - skew;
        fill_sentinel(stack.top() - 4096, 4096)?;
        let regs = UserContext::pattern(0x4e00 + skew);
        let result = signal::build_native_frame(top, &regs, sig).ok_or("the frame does not fit")?;
        let want = expected(top, &regs, sig);
        check!(
            result.sp == want.base && result.ret == regs.pc() && result.info == 0,
            "entry {result:?}, expected the frame at {:#x}",
            want.base
        );
        want.check("native frame")?;
    }
    signal::harness::reset();
    Ok(())
}

/// The reader takes a frame written from the layout alone.
pub fn parse() -> Result<(), String> {
    fresh()?;
    let stack = UserStack::new()?;
    let top = stack.top();
    fill_sentinel(top - 4096, 4096)?;
    let regs = UserContext::pattern(0x4f00);
    let image = expected(top, &regs, signal::SIGUSR2);
    crate::user_ptr::try_copy_to(image.base, &image.bytes)
        .map_err(|_| String::from("the frame is not writable"))?;
    let (parsed, sig) = signal::parse_native_frame(image.base);
    check!(parsed == regs, "decoded registers differ: {parsed:?}");
    check!(sig == signal::SIGUSR2, "decoded signal {sig}");
    signal::harness::reset();
    Ok(())
}
