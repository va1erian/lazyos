//! The Linux x86-64 signal frame, byte by byte: `struct rt_sigframe`
//! (`arch/x86/include/asm/sigframe.h`: `pretcode`, `struct ucontext`,
//! `struct siginfo`), its `struct sigcontext` and the `struct _fpstate` it
//! points to (`arch/x86/include/uapi/asm/sigcontext.h`). Offsets are the
//! headers', written here as literals.
//!
//! Where the frame goes depends on the CPU's FP state size (`FXSAVE` or
//! `XSAVE`), so that is asked of the CPU; everything else is fixed.

use super::{fill_sentinel, Expected};
use crate::arch::cpu;
use crate::arch::fpu::{self, FpState};
use crate::arch::trap::{UserContext, UserRegisters};
use crate::task::signal::{self, SigInfo};
use crate::tests::signal_suite::fresh;
use crate::tests::*;

/// The x86-64 System V red zone below the interrupted `rsp`.
const RED_ZONE: u64 = 128;
/// Bytes reserved for the frame: `pretcode` (8), `ucontext` (304) and
/// `siginfo` (128), rounded up.
const FRAME_SIZE: u64 = 512;
/// `struct ucontext` starts after `pretcode`; `uc_mcontext` 40 bytes into it.
const UCONTEXT: u64 = 8;
const MCONTEXT: u64 = 48;
const SIGMASK: u64 = 304;
const SIGINFO: u64 = 312;
/// `struct _fpx_sw_bytes` in the `FXSAVE` image, and its two markers.
const SW_BYTES: u64 = 464;
const FP_XSTATE_MAGIC1: u32 = 0x4650_5853;
const FP_XSTATE_MAGIC2: u32 = 0x4650_5845;
/// The user segments of the kernel's GDT (`arch/x86_64/gdt.rs`: null,
/// kernel code, kernel data, user data at index 3, user code at index 4),
/// with RPL 3.
const USER_CS: u16 = 0x23;
const USER_SS: u16 = 0x1b;

const HANDLER: u64 = 0x0040_2000;
const RESTORER: u64 = 0x0040_3000;

/// A register set with a different value in every register.
fn registers(top: u64, seed: u64) -> UserContext {
    let r = |n: u64| seed.wrapping_mul(0x0101_0101_0101_0101) ^ (n << 56) ^ n;
    UserContext::from_abi_registers(&UserRegisters {
        r15: r(15),
        r14: r(14),
        r13: r(13),
        r12: r(12),
        r11: r(11),
        r10: r(10),
        r9: r(9),
        r8: r(8),
        rbp: r(16),
        rdi: r(17),
        rsi: r(18),
        rdx: r(19),
        rcx: r(20),
        rbx: r(21),
        rax: r(22),
        rip: 0x0040_1000 + seed,
        rsp: top - 0x40,
        rflags: 0x246,
    })
}

/// A fixed FP image: every word of the state the CPU saves is distinct.
fn fixed_fp() -> FpState {
    let mut fp = FpState::ZERO;
    for index in 0..fpu::state_size() / 8 {
        fp.set_word(
            index,
            0x8000_0000_0000_0000 | (index as u64 * 0x0001_0203_0405_0607),
        );
    }
    fp
}

/// Where the frame and its FP image go below `top`, from first principles:
/// the image below the red zone at 64-byte alignment (4 more bytes for the
/// second marker on an `XSAVE` CPU), the frame below it with `rsp + 8`
/// 16-aligned, as if entered by `call`.
fn placement(top: u64) -> (u64, u64) {
    let size = fpu::state_size() as u64;
    let xsave = cpu::xsave_mask() != 0;
    let fp_bytes = size + if xsave { 4 } else { 0 };
    let fp = (top - RED_ZONE - fp_bytes) & !63;
    let frame = ((fp - (FRAME_SIZE + 8)) & !15) + 8;
    (frame, fp)
}

/// What the frame for `regs`, `info` and the two masks (kernel order) must
/// look like, from the frame to `top`.
fn expected(
    top: u64,
    regs: &UserContext,
    sig: u8,
    info: &SigInfo,
    masks: (u64, u64),
    fp: &FpState,
) -> Expected {
    let (frame, fp_addr) = placement(top);
    let xsave = cpu::xsave_mask() != 0;
    let mut want = Expected::new(frame, (top - frame) as usize);
    want.u64(frame, RESTORER); // pretcode
    want.u64(frame + 8, u64::from(xsave)); // uc_flags: UC_FP_XSTATE
    want.u64(frame + 16, 0); // uc_link
    want.u64(frame + 24, 0); // uc_stack.ss_sp
    want.u32(frame + 32, 0); // uc_stack.ss_flags (its padding is not written)
    want.u64(frame + 40, 0); // uc_stack.ss_size
    let mc = frame + MCONTEXT;
    let regs = regs.abi_registers();
    let gp = [
        regs.r8,
        regs.r9,
        regs.r10,
        regs.r11,
        regs.r12,
        regs.r13,
        regs.r14,
        regs.r15,
        regs.rdi,
        regs.rsi,
        regs.rbp,
        regs.rbx,
        regs.rdx,
        regs.rax,
        regs.rcx,
        regs.rsp,
        regs.rip,
        regs.rflags,
    ];
    for (index, value) in gp.iter().enumerate() {
        want.u64(mc + 8 * index as u64, *value);
    }
    want.u16(mc + 144, USER_CS); // cs
    want.u16(mc + 146, 0); // gs
    want.u16(mc + 148, 0); // fs
    want.u16(mc + 150, USER_SS); // ss
    want.u64(mc + 152, 0); // err
    want.u64(mc + 160, 0); // trapno
    want.u64(mc + 168, masks.0 >> 1); // oldmask, Linux bit order (sig - 1)
    want.u64(mc + 176, 0); // cr2
    want.u64(mc + 184, fp_addr); // fpstate
    want.u64(frame + SIGMASK, masks.1 >> 1); // uc_sigmask
    let si = frame + SIGINFO;
    want.u32(si, u32::from(sig)); // si_signo
    want.u32(si + 4, 0); // si_errno
    want.u32(si + 8, info.code as u32); // si_code
    want.u32(si + 12, 0);
    let fault = matches!(sig, 4 | 7 | 8 | 11) && (1..0x80).contains(&info.code);
    if fault {
        want.u64(si + 16, info.addr); // si_addr
    } else {
        want.u32(si + 16, info.pid as u32); // si_pid / si_tid
        want.u32(si + 20, info.uid); // si_uid / si_overrun
        if info.code == -2 {
            want.u64(si + 24, info.addr); // SI_TIMER: si_value
        }
    }
    let size = fpu::state_size() as u64;
    for index in 0..size / 8 {
        want.u64(fp_addr + 8 * index, fp.word(index as usize));
    }
    want.put(fp_addr + SW_BYTES, &[0; 48]);
    if xsave {
        want.u32(fp_addr + SW_BYTES, FP_XSTATE_MAGIC1);
        want.u32(fp_addr + SW_BYTES + 4, size as u32 + 4); // extended_size
        want.u64(fp_addr + SW_BYTES + 8, fpu::xfeatures());
        want.u32(fp_addr + SW_BYTES + 16, size as u32); // xstate_size
        want.u32(fp_addr + size, FP_XSTATE_MAGIC2);
    }
    want
}

/// Build the frame for `sig` and `info` on a sentinel-filled stack and
/// compare every byte from the frame to the stack top.
fn build_and_compare(sig: u8, info: SigInfo, what: &str) -> Result<(), String> {
    fresh()?;
    let stack = UserStack::new()?;
    let top = stack.top();
    fill_sentinel(top - 8192, 8192)?;
    let regs = registers(top, u64::from(sig));
    let masks = (
        (1u64 << signal::SIGUSR2) | (1 << signal::SIGTERM),
        (1u64 << signal::SIGUSR1) | (1 << 40),
    );
    let fp = fixed_fp();
    let result = signal::build_linux_frame_fp(
        top,
        &regs,
        sig,
        HANDLER,
        signal::SA_SIGINFO,
        RESTORER,
        masks.0,
        masks.1,
        &info,
        &fp,
    )
    .ok_or("the frame does not fit")?;
    let want = expected(top, &regs, sig, &info, masks, &fp);
    let frame = want.base;
    check!(
        result.pc == HANDLER
            && result.sp == frame
            && result.info == frame + SIGINFO
            && result.ucontext == frame + UCONTEXT,
        "{what}: entry {result:?}, expected the frame at {frame:#x}"
    );
    want.check(what)
}

/// A fault's siginfo carries `si_addr`.
pub fn fault_info() -> Result<(), String> {
    let info = SigInfo::fault(signal::SEGV_ACCERR, 0xdead_beef_0000);
    build_and_compare(signal::SIGSEGV, info, "fault frame")
}

/// A sent signal's siginfo carries the sender's pid and uid, even for a
/// fault signal (`SIGSEGV` from `kill` is not a fault).
pub fn sender_info() -> Result<(), String> {
    let info = SigInfo {
        code: signal::SI_USER,
        pid: 0x1234,
        uid: 0x5678,
        addr: 0xffff_0000,
    };
    build_and_compare(signal::SIGSEGV, info, "sender frame")
}

/// A POSIX timer's siginfo carries the timer id, overrun and value.
pub fn timer_info() -> Result<(), String> {
    let info = SigInfo::timer(7, 3, 0xfeed_face_cafe);
    build_and_compare(signal::SIGALRM, info, "timer frame")
}

/// `rt_sigreturn`'s reader decodes a frame written from the layout alone,
/// and refuses one that is not user memory.
pub fn parse() -> Result<(), String> {
    fresh()?;
    let stack = UserStack::new()?;
    let top = stack.top();
    fill_sentinel(top - 8192, 8192)?;
    let regs = registers(top, 0x77);
    let saved = (1u64 << signal::SIGINT) | (1 << signal::SIGCHLD) | (1 << 63);
    let info = SigInfo::kernel();
    let image = expected(top, &regs, signal::SIGUSR1, &info, (0, saved), &fixed_fp());
    crate::user_ptr::try_copy_to(image.base, &image.bytes)
        .map_err(|_| String::from("the frame is not writable"))?;
    let (parsed, mask) =
        signal::harden::parse_frame(image.base + 8).ok_or("a well-formed frame was refused")?;
    check!(parsed == regs, "decoded registers differ: {parsed:?}");
    check!(mask == saved, "decoded mask {mask:#x}, expected {saved:#x}");
    // With the user-pointer checks on, as in a real `rt_sigreturn`: the suite
    // trusts kernel pointers, and then an unmapped user address is read raw.
    let trusted = crate::user_ptr::set_trust_kernel_pointers(false);
    let refused = [0, 8, 0x1000, 0xdead_0000, crate::mem::USER_END]
        .into_iter()
        .find(|&sp| signal::harden::parse_frame(sp).is_some());
    crate::user_ptr::set_trust_kernel_pointers(trusted);
    check!(refused.is_none(), "a frame at {refused:#x?} was accepted");
    Ok(())
}
