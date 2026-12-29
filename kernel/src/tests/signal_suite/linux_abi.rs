//! The Linux `rt_sigframe`/`sigset_t` ABI: handler-frame round-trip,
//! signal numbering, `rt_sigprocmask`/`rt_sigaction` boundary checks,
//! a mask soak, and stop/continue.

use super::*;
use crate::arch::psabi;
use crate::process::linux::abi;

/// Whether `sp` is where a function's first instruction finds its stack:
/// `psabi::CALL_BIAS` past a `psabi::STACK_ALIGN` boundary.
fn call_aligned(sp: u64) -> bool {
    (sp + psabi::CALL_BIAS) % psabi::STACK_ALIGN == 0
}

/// The Linux `sigset_t` the frame at `frame` restores, read through the
/// ABI backend.
fn frame_sigmask(frame: u64) -> Result<u64, String> {
    abi::decode(frame)
        .map(|(_, mask)| mask)
        .ok_or_else(|| String::from("frame unreadable"))
}

/// The Linux `rt_sigframe` layout round-trips: the handler's `pretcode`,
/// `siginfo_t` and `ucontext_t` read back as written, and the native frame
/// parser recovers the interrupted registers.
pub fn handler_frame_roundtrip() -> Result<(), String> {
    fresh()?;
    let stack = UserStack::new()?;
    let top = stack.top();
    let mut regs = crate::arch::trap::UserContext::pattern(0x1000);
    regs.set_pc(0x0040_1000);
    regs.set_sp(top - 0x80);
    regs.set_flags(0x202);
    let sa_mask = signal::bit(signal::SIGUSR2);
    let saved_mask = signal::bit(signal::SIGUSR1) | signal::bit(signal::SIGTERM);
    let info = SigInfo::fault(signal::SEGV_ACCERR, 0xdead_beef);
    let result = signal::build_linux_frame(
        top,
        &regs,
        signal::SIGSEGV,
        0x0040_2000,
        signal::SA_SIGINFO,
        0x0040_3000,
        sa_mask,
        saved_mask,
        &info,
    )
    .ok_or("frame does not fit the stack")?;
    check!(result.pc == 0x0040_2000, "handler pc is {:#x}", result.pc);
    check!(
        result.ret == 0x0040_3000,
        "handler returns to {:#x}",
        result.ret
    );
    // The handler is entered as if by `call`.
    check!(
        call_aligned(result.sp),
        "handler entry sp {:#x} is not call-aligned",
        result.sp
    );
    let signo = unsafe { core::ptr::read_volatile(result.info as *const i32) };
    check!(signo == signal::SIGSEGV as i32, "siginfo signo is {signo}");
    // The frame itself carries the masks.
    let raw = frame_sigmask(result.sp)?;
    check!(
        raw == saved_mask,
        "uc_sigmask is {raw:#x}, expected {:#x}",
        saved_mask
    );
    // What only this CPU's frame has: `pretcode` (the restorer, popped by
    // the handler's `ret`) and the handler's own mask in `sigcontext`.
    #[cfg(target_arch = "x86_64")]
    crate::tests::x86::signal_frame::check_layout(result.sp, 0x0040_3000, sa_mask)?;
    let (restored, mask) = signal::harden::parse_frame(result.sp + abi::SIGRETURN_SP_OFFSET)
        .ok_or("frame unreadable")?;
    check!(mask == saved_mask, "saved mask is {mask:#x}");
    check!(restored == regs, "restored registers differ: {restored:?}");

    // Whatever the alignment of the stack top (an `rsp` or a `sigaltstack`
    // end), both handlers are entered call-aligned: Rust's SIGSEGV handler
    // died of `#GP` on its first `movaps` before this held.
    for skew in 0..16u64 {
        let skewed = top - 64 - skew;
        let linux = signal::build_linux_frame(
            skewed,
            &regs,
            signal::SIGSEGV,
            0x0040_2000,
            0,
            0x0040_3000,
            0,
            0,
            &info,
        )
        .ok_or("skewed frame does not fit")?;
        let native = signal::build_native_frame(skewed, &regs, signal::SIGTERM)
            .ok_or("skewed native frame does not fit")?;
        check!(
            call_aligned(linux.sp) && call_aligned(native.sp),
            "top {skewed:#x}: handler sp {:#x} / native {:#x} not call-aligned",
            linux.sp,
            native.sp
        );
    }
    let native = signal::build_native_frame(top, &regs, signal::SIGTERM)
        .ok_or("native frame does not fit")?;
    let (native_regs, native_sig) = signal::parse_native_frame(native.sp);
    check!(
        native_sig == signal::SIGTERM,
        "native frame signal is {native_sig}"
    );
    check!(native_regs == regs, "native frame lost registers");
    check!(
        native.ret == regs.pc(),
        "a native handler returns to {:#x}, not the interrupted {:#x}",
        native.ret,
        regs.pc()
    );
    signal::harness::reset();
    Ok(())
}

/// Signals are numbered as in Linux's `sigset_t`: 1..=64 are bits 0..=63,
/// each its own, and together they fill the set.
pub fn sigset_numbering() -> Result<(), String> {
    check!(
        signal::bit(signal::SIGHUP) == 1 && signal::bit(64) == 1 << 63,
        "SIGHUP is {:#x}, signal 64 is {:#x}",
        signal::bit(signal::SIGHUP),
        signal::bit(64)
    );
    let mut all = 0u64;
    for sig in 1..signal::NSIG as u8 {
        let bit = signal::bit(sig);
        check!(
            bit.trailing_zeros() == u32::from(sig) - 1 && all & bit == 0,
            "signal {sig} is {bit:#x}"
        );
        all |= bit;
    }
    check!(all == u64::MAX, "the 64 signals fill only {all:#x}");
    Ok(())
}

/// `rt_sigprocmask` and `rt_sigaction` take a Linux `sigset_t`, store it less
/// the uncatchable pair, and report the same set back.
pub fn linux_sigprocmask_sigset_boundary() -> Result<(), String> {
    fresh()?;
    let me = task::current();

    // SIGUSR2 = 12: bit 11.
    let block = 1u64 << (signal::SIGUSR2 - 1);
    let e = process::linux::dispatch_for_test(
        14,
        signal::SIG_BLOCK,
        core::ptr::addr_of!(block) as u64,
        0,
    );
    check!(e == 0, "rt_sigprocmask(SIG_BLOCK) returned {e:#x}");
    check!(
        signal::blocked(me) == signal::bit(signal::SIGUSR2),
        "kernel blocked mask is {:#x}",
        signal::blocked(me)
    );
    let mut old = 0u64;
    let e = process::linux::dispatch_for_test(14, 0, 0, core::ptr::addr_of_mut!(old) as u64);
    check!(
        e == 0 && old == block,
        "oldset is {old:#x} (ret {e:#x}), expected {block:#x}"
    );

    // SIGKILL/SIGSTOP (bits 8/18) are dropped, never stored raw.
    let uncatchable = (1u64 << (signal::SIGKILL - 1)) | (1u64 << (signal::SIGSTOP - 1));
    let e = process::linux::dispatch_for_test(
        14,
        signal::SIG_BLOCK,
        core::ptr::addr_of!(uncatchable) as u64,
        0,
    );
    check!(e == 0, "blocking SIGKILL/SIGSTOP returned {e:#x}");
    check!(
        signal::blocked(me) & (signal::bit(signal::SIGKILL) | signal::bit(signal::SIGSTOP)) == 0,
        "uncatchable bits entered the kernel mask: {:#x}",
        signal::blocked(me)
    );

    // Unblocking clears exactly the requested bit.
    let e = process::linux::dispatch_for_test(
        14,
        signal::SIG_UNBLOCK,
        core::ptr::addr_of!(block) as u64,
        0,
    );
    check!(e == 0, "rt_sigprocmask(SIG_UNBLOCK) returned {e:#x}");
    check!(
        signal::blocked(me) == 0,
        "SIGUSR2 stayed blocked: {:#x}",
        signal::blocked(me)
    );

    // SIG_SETMASK with the lowest and the highest signal keeps both.
    let set = 1u64 | (1u64 << 63);
    let e = process::linux::dispatch_for_test(
        14,
        signal::SIG_SETMASK,
        core::ptr::addr_of!(set) as u64,
        0,
    );
    check!(e == 0, "rt_sigprocmask(SIG_SETMASK) returned {e:#x}");
    check!(
        signal::blocked(me) == set,
        "SIG_SETMASK stored {:#x}",
        signal::blocked(me)
    );

    // `rt_sigaction`: `sa_mask` is stored and reported back with the
    // uncatchable bits filtered.
    let mut action = [0u64; 4];
    action[0] = 0x40_1000;
    action[2] = 0x40_2000;
    action[3] = (1u64 << (signal::SIGUSR2 - 1)) | (1u64 << (signal::SIGKILL - 1));
    let e =
        process::linux::dispatch_for_test(13, signal::SIGTERM as u64, action.as_ptr() as u64, 0);
    check!(e == 0, "rt_sigaction(SIGTERM) returned {e:#x}");
    check!(
        signal::action(me, signal::SIGTERM)
            == Disposition::Handler {
                handler: 0x40_1000,
                flags: 0,
                restorer: 0x40_2000,
                mask: signal::bit(signal::SIGUSR2),
            },
        "stored action is {:?}",
        signal::action(me, signal::SIGTERM)
    );
    let mut old = [0u64; 4];
    let e =
        process::linux::dispatch_for_test(13, signal::SIGTERM as u64, 0, old.as_mut_ptr() as u64);
    check!(
        e == 0 && old[3] == 1 << (signal::SIGUSR2 - 1),
        "reported sa_mask is {:#x} (ret {e:#x})",
        old[3]
    );

    signal::set_blocked(me, 0);
    signal::harness::reset();
    Ok(())
}

/// Soak: hundreds of thousands of Linux sets through the `rt_sigprocmask`
/// handler, then thousands through the frame builder
/// and parser, asserting after every cycle that no bit drifted.
pub fn linux_sigset_soak() -> Result<(), String> {
    fresh()?;
    let me = task::current();
    const ROUNDS: u32 = 500_000;
    let mut seed: u64 = 0x243f_6a88_85a3_08d3;
    let uncatchable = signal::bit(signal::SIGKILL) | signal::bit(signal::SIGSTOP);
    for round in 0..ROUNDS {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        // Block, query back, then clear. The kernel mask must be exactly the
        // set minus the uncatchable bits.
        let set = seed;
        let e = process::linux::dispatch_for_test(
            14,
            signal::SIG_BLOCK,
            core::ptr::addr_of!(set) as u64,
            0,
        );
        if e != 0 {
            return Err(format!("round {round}: rt_sigprocmask returned {e:#x}"));
        }
        let expected = set & !uncatchable;
        let observed = signal::blocked(me);
        if observed != expected {
            return Err(format!(
                "round {round}: kernel mask {observed:#018x}, expected {expected:#018x}"
            ));
        }
        let mut old = 0u64;
        let e = process::linux::dispatch_for_test(14, 0, 0, core::ptr::addr_of_mut!(old) as u64);
        if e != 0 || old != expected {
            return Err(format!(
                "round {round}: oldset {old:#018x}, expected {:#018x}",
                expected
            ));
        }
        let clear = 0u64;
        let e = process::linux::dispatch_for_test(
            14,
            signal::SIG_SETMASK,
            core::ptr::addr_of!(clear) as u64,
            0,
        );
        if e != 0 || signal::blocked(me) != 0 {
            return Err(format!(
                "round {round}: clear left {:#x}",
                signal::blocked(me)
            ));
        }
    }

    // The frame boundary round-trips the same masks without drift.
    let stack = UserStack::new()?;
    let top = stack.top();
    let regs = crate::arch::trap::UserContext::default();
    let info = SigInfo::user(0, signal::SI_USER);
    for round in 0..4096u32 {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let saved = seed;
        let result = signal::build_linux_frame(
            top,
            &regs,
            signal::SIGUSR1,
            0x0040_1000,
            0,
            0x0040_2000,
            0,
            saved,
            &info,
        )
        .ok_or("frame does not fit the stack")?;
        let (_, parsed) = signal::harden::parse_frame(result.sp + abi::SIGRETURN_SP_OFFSET)
            .ok_or("frame unreadable")?;
        let raw = frame_sigmask(result.sp)?;
        if parsed != saved || raw != saved {
            return Err(format!(
                "frame round {round}: saved {saved:#018x}, parsed {parsed:#018x}, uc_sigmask {raw:#018x}"
            ));
        }
    }

    signal::harness::reset();
    Ok(())
}

/// A stop signal parks the whole process and only `SIGCONT` resumes it.
pub fn stop_continue() -> Result<(), String> {
    fresh()?;
    let child = task::spawn_fork().map_err(|error| format!("spawn: {error}"))?;
    send(child, signal::SIGSTOP)?;
    check!(
        task::harness::state(child)
            == Some(TaskState::Blocked {
                wait: WaitKind::Signal,
                deadline: None
            }),
        "SIGSTOP did not park the child: {:?}",
        task::harness::state(child)
    );
    send(child, signal::SIGCONT)?;
    check!(
        task::harness::state(child) == Some(TaskState::Runnable),
        "SIGCONT did not resume the child: {:?}",
        task::harness::state(child)
    );
    task::harness::finish(child, 0);
    check!(task::reap_child().is_some(), "child was not reapable");
    task::harness::reset();
    signal::harness::reset();
    Ok(())
}
