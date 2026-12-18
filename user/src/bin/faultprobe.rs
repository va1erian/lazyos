//! `faultprobe` (`/system/bin/faultprobe`): a ring-3 program that misbehaves on purpose
//! (issue #7), to prove the kernel contains user faults.
//!
//! Run it from the shell as `exec /system/bin/faultprobe <mode>`. Each mode provokes one
//! exception the kernel must turn into the death of *this* process only, with
//! the `128 + signal` exit status; the shell then prints the verdict and its
//! prompt comes back:
//!
//! | mode | what it does | exception | signal |
//! |------|--------------|-----------|--------|
//! | `null` | reads address 0 | #PF | SIGSEGV (11) |
//! | `kernel` | writes a kernel address | #PF | SIGSEGV (11) |
//! | `priv` | executes `cli` in ring 3 | #GP | SIGSEGV (11) |
//! | `div` | divides by zero | #DE | SIGFPE (8) |
//! | `ud` | executes `ud2` | #UD | SIGILL (4) |
//!
//! With no mode (or an unknown one) it exits 0 without faulting.

#![no_std]
#![no_main]

use core::panic::PanicInfo;
use user::sys;

user::entry! {
    let mut args = [0u8; 32];
    let len = sys::service_args(&mut args).min(args.len());
    let mode = core::str::from_utf8(&args[..len]).unwrap_or("").trim();
    sys::write_str("faultprobe: mode ");
    sys::write_str(mode);
    sys::write_str("\n");
    match mode {
        "null" => null_read(),
        "kernel" => kernel_write(),
        "priv" => user::arch::privileged_instruction(),
        "div" => user::arch::divide_by_zero(),
        "ud" => user::arch::undefined_instruction(),
        _ => {}
    }
    sys::write_str("faultprobe: no fault requested\n");
    sys::exit(0)
}

fn null_read() {
    // SAFETY: deliberately faults; address 0 is never mapped in user space.
    let value = unsafe { core::ptr::read_volatile(core::ptr::null::<u64>()) };
    core::hint::black_box(value);
}

/// The kernel half's first byte on a 64-bit CPU. A 32-bit program (a
/// WebAssembly module) cannot name it: it writes its memory's last word of
/// a 4 GiB space instead, past what it was given, which traps.
const KERNEL_ADDRESS: u64 = 0xffff_8000_0000_0000;

fn kernel_write() {
    let address = usize::try_from(KERNEL_ADDRESS).unwrap_or(usize::MAX & !7);
    // SAFETY: deliberately faults; the kernel half is supervisor-only, so a
    // ring-3 write must be refused by the CPU (a module's write past its
    // memory traps).
    unsafe { core::ptr::write_volatile(address as *mut u64, 1) };
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    sys::exit(1)
}
