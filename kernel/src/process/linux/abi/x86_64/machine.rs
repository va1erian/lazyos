//! What x86-64 Linux says about the machine: its name in `uname` and
//! `/proc/version`, the ELF machine its programs carry, `/proc/cpuinfo`,
//! and `arch_prctl`, the one syscall only this CPU has.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::arch::x86_64 as x86;

use crate::process::linux::errno::{err, EINVAL};
use crate::task;
use crate::user_ptr;

/// `utsname.machine`, and the machine `/proc/version` names.
pub(crate) const MACHINE: &str = "x86_64";

/// `e_machine` of the programs this CPU runs: `EM_X86_64`. The native
/// personality's programs carry it too (`process::elfhdr`).
pub(crate) const ELF_MACHINE: u16 = 0x3e;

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

/// The `cpuid` brand string, or a generic name on a CPU without one.
fn cpu_brand() -> String {
    let max = x86::__cpuid(0x8000_0000).eax;
    if max < 0x8000_0004 {
        return String::from("x86_64 processor");
    }
    let mut bytes = Vec::with_capacity(48);
    for leaf in 0x8000_0002..=0x8000_0004u32 {
        let r = x86::__cpuid(leaf);
        for word in [r.eax, r.ebx, r.ecx, r.edx] {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
    }
    let text = String::from_utf8_lossy(&bytes);
    String::from(text.trim_matches(char::from(0)).trim())
}

/// The `cpuid` vendor string (`GenuineIntel`, `AuthenticAMD`, ...).
fn cpu_vendor() -> String {
    let r = x86::__cpuid(0);
    let mut bytes = Vec::with_capacity(12);
    for word in [r.ebx, r.edx, r.ecx] {
        bytes.extend_from_slice(&word.to_le_bytes());
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// `/proc/cpuinfo`: one processor, with what `CPUID` reports and the
/// extended state the kernel saves.
pub(crate) fn cpuinfo() -> String {
    let leaf1 = x86::__cpuid(1);
    let family = (leaf1.eax >> 8) & 0xf;
    let model = (leaf1.eax >> 4) & 0xf;
    let mut flags = String::from("fpu tsc cx8 cmov mmx fxsr sse sse2");
    for (bit, name) in [(0, "pni"), (9, "ssse3"), (19, "sse4_1"), (20, "sse4_2")] {
        if leaf1.ecx & (1 << bit) != 0 {
            flags.push(' ');
            flags.push_str(name);
        }
    }
    // Linux lists `xsave`/`avx` only for state the OS enabled (issue #822):
    // a program that reads this instead of `CPUID` must not see AVX the
    // kernel does not save.
    if crate::arch::cpu::xsave_mask() & crate::arch::fpu::XFEATURE_AVX != 0 {
        flags.push_str(" xsave avx");
        let avx2 = x86::__cpuid(0).eax >= 7 && x86::__cpuid_count(7, 0).ebx & (1 << 5) != 0;
        if avx2 {
            flags.push_str(" avx2");
        }
    }
    format!(
        "processor\t: 0\nvendor_id\t: {}\ncpu family\t: {family}\nmodel\t\t: {model}\n\
         model name\t: {}\ncpu cores\t: 1\nflags\t\t: {flags}\n\n",
        cpu_vendor(),
        cpu_brand()
    )
}
