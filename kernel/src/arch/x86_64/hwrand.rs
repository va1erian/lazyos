//! S14, the CPU's own random number generator: `RDSEED`, then `RDRAND`,
//! when `CPUID` reports them. Re-exported as `arch::cpu::hw_random`.

use core::arch::x86_64::{__cpuid, __cpuid_count};
use core::sync::atomic::{AtomicU8, Ordering};

/// What `CPUID` reported, found once: bit 0 `RDSEED`, bit 1 `RDRAND`, bit 7
/// set once probed. `CPUID` exits to the hypervisor, so it is not asked on
/// every reseed.
static UNITS: AtomicU8 = AtomicU8::new(0);
const RDSEED: u8 = 1;
const RDRAND: u8 = 2;
const PROBED: u8 = 0x80;

fn units() -> u8 {
    let known = UNITS.load(Ordering::Relaxed);
    if known & PROBED != 0 {
        return known;
    }
    let mut found = PROBED;
    // Leaf 1 ECX bit 30: RDRAND.
    if __cpuid(1).ecx & (1 << 30) != 0 {
        found |= RDRAND;
    }
    // Leaf 7 EBX bit 18: RDSEED, asked only once leaf 0 says leaf 7 exists.
    if __cpuid(0).eax >= 7 && __cpuid_count(7, 0).ebx & (1 << 18) != 0 {
        found |= RDSEED;
    }
    UNITS.store(found, Ordering::Relaxed);
    found
}

/// One word from the hardware generator, or `None` when the CPU has none or
/// it keeps reporting failure over a bounded number of retries.
pub fn hw_random() -> Option<u64> {
    let units = units();
    let mut value = 0u64;
    if units & RDSEED != 0 {
        for _ in 0..10 {
            // SAFETY: CPUID reported RDSEED; the intrinsic writes one word
            // through a valid `&mut u64`.
            if unsafe { core::arch::x86_64::_rdseed64_step(&mut value) } == 1 {
                return Some(value);
            }
        }
    }
    // RDSEED can fail transiently under contention; RDRAND is the fallback.
    if units & RDRAND != 0 {
        for _ in 0..10 {
            // SAFETY: CPUID reported RDRAND; the intrinsic writes one word
            // through a valid `&mut u64`.
            if unsafe { core::arch::x86_64::_rdrand64_step(&mut value) } == 1 {
                return Some(value);
            }
        }
    }
    None
}
