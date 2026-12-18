//! The hypervisor under the x86-64 suite: its CPUID signature, and whether
//! it runs the guest with hardware acceleration (`deadline_suite`'s timing
//! bounds).

/// The hypervisor's CPUID signature (leaf 0x4000_0000), if one is reported.
pub(in crate::tests) fn hypervisor() -> Option<[u8; 12]> {
    use core::arch::x86_64::__cpuid;
    if __cpuid(1).ecx & (1 << 31) == 0 {
        return None;
    }
    let leaf = __cpuid(0x4000_0000);
    let mut sig = [0u8; 12];
    sig[..4].copy_from_slice(&leaf.ebx.to_le_bytes());
    sig[4..8].copy_from_slice(&leaf.ecx.to_le_bytes());
    sig[8..].copy_from_slice(&leaf.edx.to_le_bytes());
    Some(sig)
}

/// Whether QEMU runs this guest with hardware acceleration (WHPX reports
/// Hyper-V's signature, KVM its own); TCG reports none or `TCGTCGTCGTCG`.
/// Timing bounds are only enforced where virtual time is real time.
pub(in crate::tests) fn accelerated() -> bool {
    matches!(
        hypervisor().as_ref().map(|s| &s[..]),
        Some(b"Microsoft Hv") | Some(b"KVMKVMKVM\0\0\0")
    )
}
