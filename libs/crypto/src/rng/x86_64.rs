//! x86-64's entropy sources: the TSC and `RDRAND`.

/// The TSC.
#[inline]
pub(super) fn cycles() -> Option<u64> {
    // SAFETY: `rdtsc` is unprivileged and has no memory side effects.
    Some(unsafe { core::arch::x86_64::_rdtsc() })
}

/// Whether CPUID reports the `RDRAND` instruction (leaf 1, ECX bit 30).
pub fn rdrand_available() -> bool {
    // CPUID leaf 1 always exists on x86_64; `__cpuid` is safe.
    let leaf = core::arch::x86_64::__cpuid(1);
    leaf.ecx & (1 << 30) != 0
}

/// Sixteen RDRAND words (two 64-bit reads per mix, repeated), or `None` when
/// the instruction is unavailable or every read reports failure.
///
/// RDRAND returns a 64-bit value with up to 2^64 tries before failure; one
/// success is enough, and reading several words gives the pool the 128+ bits
/// of entropy a seed needs.
pub fn rdrand_words() -> Option<[u64; 16]> {
    if !rdrand_available() {
        return None;
    }
    let mut words = [0u64; 16];
    let mut successes = 0usize;
    for word in words.iter_mut() {
        let mut value = 0u64;
        // SAFETY: guarded by the CPUID check above; `rdrand` is a machine
        // instruction with no memory operands, and a failure leaves
        // `value` untouched and is retried by the caller path.
        let ok = unsafe { core::arch::x86_64::_rdrand64_step(&mut value) };
        if ok == 1 {
            *word = value;
            successes += 1;
        } else {
            return None;
        }
    }
    if successes == 16 {
        Some(words)
    } else {
        None
    }
}
