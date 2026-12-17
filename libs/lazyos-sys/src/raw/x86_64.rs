//! The x86-64 gate: `int 0x80` with the `cpu x86_64` lines of
//! `abi/syscalls.abi` (`tests/abi_convention.rs` holds this file to them).
//!
//! `rax` is the syscall number, the arguments go in `rdi`, `rsi`, `rdx`,
//! `r10`, `r8`, and the result comes back in `rax` (a value, or a negative
//! errno). The kernel's stub saves and restores the argument registers, but
//! `rcx` and `r11` are *not* preserved, so the asm declares
//! `clobber_abi("sysv64")`; without it the compiler may keep a live value in
//! them across the gate (issue #91 hit exactly that in `bootstrap()`).

/// One native syscall with five arguments; the raw `rax` value.
///
/// # Safety
///
/// As [`super::syscall5`].
#[inline(always)]
pub(super) unsafe fn syscall5(nr: u64, a1: u64, a2: u64, a3: u64, a4: u64, a5: u64) -> i64 {
    let code: u64;
    // SAFETY: the native gate with its register convention (see the module
    // docs); the caller upholds the pointer contract of `super::syscall5`, and
    // rcx/r11 plus every sysv64 caller-saved register are declared clobbered.
    unsafe {
        core::arch::asm!(
            "int 0x80",
            inlateout("rax") nr => code,
            in("rdi") a1,
            in("rsi") a2,
            in("rdx") a3,
            in("r10") a4,
            in("r8") a5,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
            clobber_abi("sysv64"),
        );
    }
    code as i64
}

/// Syscall 0 (`exit`) with `code`; never returns.
#[inline(always)]
pub(super) fn exit(code: u32) -> ! {
    // SAFETY: syscall 0 takes no pointer and does not return to this task.
    unsafe {
        core::arch::asm!(
            "int 0x80",
            in("rax") crate::nr::EXIT,
            in("rdi") code as u64,
            options(noreturn, nostack),
        );
    }
}

/// Linux `uname(2)` (63 on x86-64), issued with `syscall`, which LazyOS
/// and Linux both answer; `crate::detect` asks it the kernel's name.
///
/// # Safety
///
/// `uts` points at a writable `struct utsname` (six 65-byte fields).
#[cfg(target_os = "linux")]
#[inline(always)]
pub(crate) unsafe fn linux_uname(uts: *mut u8) -> i64 {
    const SYS_UNAME: i64 = 63;
    let code: i64;
    // SAFETY: the caller's contract: `rdi` points at a writable `utsname`;
    // rcx/r11 are clobbered by the instruction.
    unsafe {
        core::arch::asm!(
            "syscall",
            inlateout("rax") SYS_UNAME => code,
            in("rdi") uts,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    code
}
