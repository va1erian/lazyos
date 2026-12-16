//! What x86-64 Linux says about the machine: its name in `uname` and
//! `/proc/version`, `/proc/cpuinfo`, and `arch_prctl`, the one syscall only
//! this CPU has.

use alloc::format;
use alloc::string::String;

use crate::process::linux::errno::{err, EINVAL};
use crate::task;
use crate::user_ptr;

/// `utsname.machine`, and the machine `/proc/version` names.
pub(crate) const MACHINE: &str = "x86_64";

/// `arch_prctl(code, addr)`: the `%fs` base musl's TLS setup needs. The
/// two `GET` codes report 0, whatever the base is.
pub(crate) fn sys_arch_prctl(code: u64, addr: u64) -> u64 {
    match code {
        0x1001 => 0, // SET_GS: not used by musl; the kernel programs no GS base.
        0x1002 => {
            // SET_FS. Reject a non-canonical base before it reaches the MSR:
            // `wrmsr IA32_FS_BASE` would raise #GP in ring 0 (issue #222).
            if task::set_tls(addr) {
                0
            } else {
                err(EINVAL)
            }
        }
        0x1003 | 0x1004 => {
            // GET_FS / GET_GS: write the base to *addr.
            // Safety: user pointer (the syscall ABI's contract).
            unsafe { user_ptr::write::<u64>(addr, 0) };
            0
        }
        _ => err(EINVAL),
    }
}

/// `/proc/cpuinfo`: one processor, with what the CPU says about itself
/// (`arch::cpu::identity`) and the extended state the kernel saves.
pub(crate) fn cpuinfo() -> String {
    let cpu = crate::arch::cpu::identity();
    let mut flags = String::from("fpu tsc cx8 cmov mmx fxsr sse sse2");
    let features = &cpu.features;
    for (present, name) in [
        (features.sse3, "pni"),
        (features.ssse3, "ssse3"),
        (features.sse4_1, "sse4_1"),
        (features.sse4_2, "sse4_2"),
    ] {
        if present {
            flags.push(' ');
            flags.push_str(name);
        }
    }
    // Linux lists `xsave`/`avx` only for state the OS enabled (issue #822):
    // a program that reads this instead of `CPUID` must not see AVX the
    // kernel does not save.
    if crate::arch::cpu::xsave_mask() & crate::arch::fpu::XFEATURE_AVX != 0 {
        flags.push_str(" xsave avx");
        if features.avx2 {
            flags.push_str(" avx2");
        }
    }
    let brand = cpu.brand.as_deref().unwrap_or("x86_64 processor");
    format!(
        "processor\t: 0\nvendor_id\t: {}\ncpu family\t: {}\nmodel\t\t: {}\n\
         model name\t: {brand}\ncpu cores\t: 1\nflags\t\t: {flags}\n\n",
        cpu.vendor, cpu.family, cpu.model
    )
}
