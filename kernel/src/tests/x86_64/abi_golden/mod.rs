//! Golden bytes of the x86-64 Linux ABI (stage A5,
//! docs/arch-abstraction-plan.md): what a program sees of the kernel,
//! pinned field by field from Linux's own x86-64 definitions so that moving
//! the encoders into the ABI backend (`process::linux::abi`) is provably a
//! move. Every expected value here is written from the Linux headers
//! (`struct stat`, `struct utsname`, `struct rt_sigframe`, `EM_X86_64`), not
//! from the kernel's own constants, so a test passes only when the bytes are
//! the ABI's.
//!
//! Each buffer is filled with a sentinel byte first: a case checks the bytes
//! the encoder writes and that it writes nothing else.

use crate::tests::signal_suite::fresh;
use crate::tests::*;

mod native;
mod sigframe;

/// The byte every buffer starts as; one the encoders never write.
const SENTINEL: u8 = 0xa5;

/// An expected image of user memory from `base`, built field by field.
struct Expected {
    base: u64,
    bytes: Vec<u8>,
}

impl Expected {
    fn new(base: u64, len: usize) -> Expected {
        Expected {
            base,
            bytes: vec![SENTINEL; len],
        }
    }

    fn put(&mut self, addr: u64, bytes: &[u8]) {
        let at = (addr - self.base) as usize;
        self.bytes[at..at + bytes.len()].copy_from_slice(bytes);
    }

    fn u16(&mut self, addr: u64, value: u16) {
        self.put(addr, &value.to_le_bytes());
    }

    fn u32(&mut self, addr: u64, value: u32) {
        self.put(addr, &value.to_le_bytes());
    }

    fn u64(&mut self, addr: u64, value: u64) {
        self.put(addr, &value.to_le_bytes());
    }

    /// Compare against user memory at `base`, naming the first byte that
    /// differs.
    fn check(&self, what: &str) -> Result<(), String> {
        let mut got = vec![0u8; self.bytes.len()];
        crate::user_ptr::try_copy_from(self.base, &mut got)
            .map_err(|_| format!("{what}: the buffer is unreadable"))?;
        match got.iter().zip(&self.bytes).position(|(a, b)| a != b) {
            None => Ok(()),
            Some(at) => Err(format!(
                "{what}: byte {at} is {:#04x}, expected {:#04x}",
                got[at], self.bytes[at]
            )),
        }
    }
}

/// Fill `len` bytes of user memory at `base` with [`SENTINEL`].
fn fill_sentinel(base: u64, len: usize) -> Result<(), String> {
    crate::user_ptr::try_copy_to(base, &vec![SENTINEL; len])
        .map_err(|_| String::from("the scratch stack is not writable"))
}

/// `struct stat` (Linux `arch/x86/include/uapi/asm/stat.h`, 64-bit): 144
/// bytes, `st_nlink` before `st_mode`, every field the kernel does not keep
/// zero, nothing past the struct written.
pub fn stat_layout() -> Result<(), String> {
    fresh()?;
    let stack = UserStack::new()?;
    let buf = stack.top() - 256;
    fill_sentinel(buf, 160)?;
    let ino = 0x1122_3344_5566_7788;
    let (mode, uid, gid) = (0o100644, 1000, 100);
    let times = [1_700_000_001, 1_700_000_002, 1_700_000_003];
    process::linux::fill_stat_for_test(buf, (ino, mode, uid, gid), 5000, 3, times);
    let mut want = Expected::new(buf, 160);
    want.put(buf, &[0; 144]);
    want.u64(buf, 0); // st_dev
    want.u64(buf + 8, ino); // st_ino
    want.u64(buf + 16, 3); // st_nlink
    want.u32(buf + 24, mode); // st_mode
    want.u32(buf + 28, uid); // st_uid
    want.u32(buf + 32, gid); // st_gid
    want.u64(buf + 40, 0); // st_rdev
    want.u64(buf + 48, 5000); // st_size
    want.u64(buf + 56, 4096); // st_blksize
    want.u64(buf + 64, 10); // st_blocks: 512-byte units, rounded up
    want.u64(buf + 72, 1_700_000_001); // st_atime
    want.u64(buf + 88, 1_700_000_002); // st_mtime
    want.u64(buf + 104, 1_700_000_003); // st_ctime
    want.check("struct stat")
}

/// `uname`: six 65-byte fields, `machine` (the fifth) is `x86_64`.
pub fn uname_machine() -> Result<(), String> {
    fresh()?;
    let stack = UserStack::new()?;
    let buf = stack.top() - 512;
    fill_sentinel(buf, 400)?;
    let result = process::linux::dispatch_for_test(63, buf, 0, 0);
    check!(result == 0, "uname returned {result:#x}");
    let mut want = Expected::new(buf, 400);
    want.put(buf, &[0; 390]);
    let fields = [
        "LazyOS",
        "lazyos",
        "0.1.0",
        env!("LAZYOS_REVISION"),
        "x86_64",
        "unknown",
    ];
    for (index, field) in fields.iter().enumerate() {
        let bytes = &field.as_bytes()[..field.len().min(64)];
        want.put(buf + 65 * index as u64, bytes);
    }
    want.check("struct utsname")?;
    let version = process::linux::proc_file_for_test("/proc/version")
        .ok_or("/proc/version is not fabricated")?;
    check!(
        version.starts_with(b"LazyOS version 0.1.0 (x86_64) Linux-compatible ABI"),
        "/proc/version is {:?}",
        String::from_utf8_lossy(&version)
    );
    let cpuinfo = process::linux::proc_file_for_test("/proc/cpuinfo")
        .ok_or("/proc/cpuinfo is not fabricated")?;
    let text = String::from_utf8_lossy(&cpuinfo);
    check!(
        text.starts_with("processor\t: 0\nvendor_id\t: ")
            && text.contains("\nflags\t\t: fpu tsc cx8 cmov mmx fxsr sse sse2"),
        "/proc/cpuinfo is {text:?}"
    );
    Ok(())
}

/// The ELF header check: `EM_X86_64` (62) is accepted, other machines are
/// refused with the loader's reason.
pub fn elf_machine() -> Result<(), String> {
    use crate::tests::loader_suite::{build_elf_with, Ph, PF_R, PF_X};
    let elf = build_elf_with(
        0x40_0000,
        &[Ph::new(0x40_0000, 0x10, 0x1000, PF_R | PF_X)],
        16,
    );
    check!(
        u16::from_le_bytes([elf[18], elf[19]]) == 62,
        "the builder wrote machine {}",
        u16::from_le_bytes([elf[18], elf[19]])
    );
    let headers = process::image::validate(&elf).map_err(|e| format!("x86-64 refused: {e}"))?;
    check!(
        headers.entry() == 0x40_0000,
        "entry is {:#x}",
        headers.entry()
    );
    // i386, ARM, AArch64, RISC-V, and x86-64 with its high byte set.
    for machine in [3u16, 40, 183, 243, 62 | 0x100] {
        let mut other = elf.clone();
        other[18..20].copy_from_slice(&machine.to_le_bytes());
        let result = process::image::validate(&other).map(|_| ());
        check!(
            result == Err("not an x86-64 ELF"),
            "machine {machine} gave {result:?}"
        );
    }
    Ok(())
}

/// The syscalls an `SA_RESTART` handler re-issues, by x86-64 number.
pub fn restart_set() -> Result<(), String> {
    let restarted = |nr: u64| {
        matches!(
            nr,
            0 | 1 | 2 | 16..=20 | 42..=47 | 61 | 72 | 73 | 85 | 202 | 242 | 243 | 247 | 257 | 288 | 295 | 296 | 327
                | 328
        )
    };
    for nr in 0..1024u64 {
        check!(
            process::linux::restartable_for_test(nr) == restarted(nr),
            "syscall {nr}: restartable is {}",
            process::linux::restartable_for_test(nr)
        );
    }
    Ok(())
}

/// `arch_prctl` (158): `ARCH_GET_FS` and `ARCH_GET_GS` write 0, `ARCH_SET_GS`
/// succeeds without effect, an unknown code is `EINVAL`.
pub fn arch_prctl_codes() -> Result<(), String> {
    fresh()?;
    const EINVAL: u64 = (-22i64) as u64;
    let stack = UserStack::new()?;
    let buf = stack.top() - 64;
    for code in [0x1003u64, 0x1004] {
        fill_sentinel(buf, 16)?;
        let result = process::linux::dispatch_for_test(158, code, buf, 0);
        check!(result == 0, "arch_prctl({code:#x}) returned {result:#x}");
        let mut want = Expected::new(buf, 16);
        want.u64(buf, 0);
        want.check("ARCH_GET_FS/GS")?;
    }
    let set_gs = process::linux::dispatch_for_test(158, 0x1001, 0x1234, 0);
    check!(set_gs == 0, "ARCH_SET_GS returned {set_gs:#x}");
    let unknown = process::linux::dispatch_for_test(158, 0x1005, buf, 0);
    check!(unknown == EINVAL, "an unknown code returned {unknown:#x}");
    Ok(())
}

pub(in crate::tests) const CASES: &[(&str, Test)] = &[
    ("x86_abi_golden_sigframe_fault", sigframe::fault_info),
    ("x86_abi_golden_sigframe_sender", sigframe::sender_info),
    ("x86_abi_golden_sigframe_timer", sigframe::timer_info),
    ("x86_abi_golden_sigframe_parse", sigframe::parse),
    ("x86_abi_golden_native_frame", native::layout),
    ("x86_abi_golden_native_frame_parse", native::parse),
    ("x86_abi_golden_stat", stat_layout),
    ("x86_abi_golden_uname", uname_machine),
    ("x86_abi_golden_elf_machine", elf_machine),
    ("x86_abi_golden_restart_set", restart_set),
    ("x86_abi_golden_arch_prctl", arch_prctl_codes),
];
