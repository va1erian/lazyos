//! The wait-set records of the `messenger` ops (issue #1047): the control
//! block `OP_WAITSET_CTL` reads and the ready record `OP_WAITSET_WAIT`
//! writes.

/// Bytes of a [`WaitControl`].
pub const WAIT_CONTROL_SIZE: usize = 32;
/// Bytes of one [`wait_ready_bytes`] record.
pub const WAIT_READY_SIZE: usize = 16;

/// One [`super::OP_WAITSET_CTL`] request, little-endian words:
/// `op: u32` (1 add, 2 modify, 3 remove), `kind: u32` (1 endpoint handle,
/// 2 notification wait end, 3 descriptor), `source: u64`, `token: u64`,
/// `interest: u32` (1 readable, 2 writable; hang-ups always report),
/// `reserved: u32` (0).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct WaitControl {
    pub op: u32,
    pub kind: u32,
    pub source: u64,
    pub token: u64,
    pub interest: u32,
}

impl WaitControl {
    /// Decode exactly [`WAIT_CONTROL_SIZE`] bytes; a reserved word that is
    /// not zero is refused, so it can be given a meaning later.
    pub fn from_bytes(bytes: &[u8]) -> Option<WaitControl> {
        if bytes.len() != WAIT_CONTROL_SIZE {
            return None;
        }
        let word = |at: usize| {
            u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
        };
        let long = |at: usize| {
            let mut raw = [0u8; 8];
            raw.copy_from_slice(&bytes[at..at + 8]);
            u64::from_le_bytes(raw)
        };
        if word(28) != 0 {
            return None;
        }
        Some(WaitControl {
            op: word(0),
            kind: word(4),
            source: long(8),
            token: long(16),
            interest: word(24),
        })
    }
}

/// One record [`super::OP_WAITSET_WAIT`] writes: `token: u64`, `events: u32`
/// (1 readable, 2 writable, 4 hang-up, 8 error), `reserved: u32` (0).
pub fn wait_ready_bytes(token: u64, events: u32) -> [u8; WAIT_READY_SIZE] {
    let mut bytes = [0u8; WAIT_READY_SIZE];
    bytes[..8].copy_from_slice(&token.to_le_bytes());
    bytes[8..12].copy_from_slice(&events.to_le_bytes());
    bytes
}
