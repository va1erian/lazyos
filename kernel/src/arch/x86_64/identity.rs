//! What the CPU says about itself (`CPUID`): its vendor, brand, family and
//! model, and the instruction-set extensions a personality reports to
//! programs (the Linux `/proc/cpuinfo` of `process::linux::abi`). Raw facts
//! only; how a personality prints them is its own.

use alloc::string::String;
use alloc::vec::Vec;
use core::arch::x86_64::{__cpuid, __cpuid_count};

/// The CPU's identity, as `CPUID` reports it.
pub struct Identity {
    /// The vendor string (`GenuineIntel`, `AuthenticAMD`, ...).
    pub vendor: String,
    /// The brand string, trimmed; `None` on a CPU without one.
    pub brand: Option<String>,
    /// The base family (leaf 1, bits 8 to 11; the extended family is not
    /// added).
    pub family: u32,
    /// The base model (leaf 1, bits 4 to 7; the extended model is not
    /// added).
    pub model: u32,
    /// The extensions beyond the x86-64 baseline a personality may list.
    pub features: Features,
}

/// Instruction-set extensions beyond the x86-64 baseline (which has x87,
/// the TSC, `CMPXCHG8B`, `CMOV`, MMX, `FXSAVE`, SSE and SSE2).
pub struct Features {
    /// SSE3 (Linux calls it `pni`).
    pub sse3: bool,
    pub ssse3: bool,
    pub sse4_1: bool,
    pub sse4_2: bool,
    /// AVX2 (leaf 7). Usable only where the kernel saves the AVX state
    /// (`fpu::XFEATURE_AVX` in `xsave_mask`).
    pub avx2: bool,
}

/// Ask the CPU who it is.
pub fn identity() -> Identity {
    let leaf1 = __cpuid(1);
    let ecx = |bit: u32| leaf1.ecx & (1 << bit) != 0;
    Identity {
        vendor: vendor(),
        brand: brand(),
        family: (leaf1.eax >> 8) & 0xf,
        model: (leaf1.eax >> 4) & 0xf,
        features: Features {
            sse3: ecx(0),
            ssse3: ecx(9),
            sse4_1: ecx(19),
            sse4_2: ecx(20),
            avx2: __cpuid(0).eax >= 7 && __cpuid_count(7, 0).ebx & (1 << 5) != 0,
        },
    }
}

/// The vendor string of leaf 0.
fn vendor() -> String {
    let r = __cpuid(0);
    let mut bytes = Vec::with_capacity(12);
    for word in [r.ebx, r.edx, r.ecx] {
        bytes.extend_from_slice(&word.to_le_bytes());
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// The brand string of leaves `0x8000_0002` to `0x8000_0004`, or `None`
/// when the CPU does not have them.
fn brand() -> Option<String> {
    if __cpuid(0x8000_0000).eax < 0x8000_0004 {
        return None;
    }
    let mut bytes = Vec::with_capacity(48);
    for leaf in 0x8000_0002..=0x8000_0004u32 {
        let r = __cpuid(leaf);
        for word in [r.eax, r.ebx, r.ecx, r.edx] {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
    }
    let text = String::from_utf8_lossy(&bytes);
    Some(String::from(text.trim_matches(char::from(0)).trim()))
}
