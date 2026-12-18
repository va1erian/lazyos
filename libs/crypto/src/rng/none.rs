//! A CPU without a backend: no entropy source. Every function says so, so a
//! caller falls back to its other seeds, and never mixes a made-up word.

/// No cycle counter.
#[inline]
pub(super) fn cycles() -> Option<u64> {
    None
}

/// No `RDRAND`.
pub fn rdrand_available() -> bool {
    false
}

/// No `RDRAND` words.
pub fn rdrand_words() -> Option<[u64; 16]> {
    None
}
