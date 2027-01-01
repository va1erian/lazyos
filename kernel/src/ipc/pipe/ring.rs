//! The bytes a pipe holds, and what was sent beside them.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use super::{rights, Mode};

/// The byte ring. `len` bytes starting at `head` are valid; the free space is
/// the rest, so the buffer wraps without a growable deque. In seqpacket mode
/// `frames` records the byte length of each queued message, oldest first.
pub(super) struct Ring {
    pub(super) buf: Vec<u8>,
    pub(super) head: usize,
    pub(super) len: usize,
    pub(super) mode: Mode,
    pub(super) frames: VecDeque<usize>,
    /// Bytes ever stored / ever taken out, so a message's descriptors can be
    /// matched to the bytes they were sent beside (`rights.rs`).
    pub(super) total_in: u64,
    pub(super) total_out: u64,
    /// Seqpacket messages ever queued / ever taken, numbering the frames so a
    /// record names its message even when that has no bytes.
    pub(super) frames_in: u64,
    pub(super) frames_out: u64,
    /// Descriptors in flight, oldest first, each tied to its message's bytes.
    pub(super) records: VecDeque<rights::Record>,
}

impl Ring {
    pub(super) fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Whether a read would make progress: any bytes, or (seqpacket) any
    /// message including a zero-length one.
    pub(super) fn has_data(&self) -> bool {
        self.len > 0 || !self.frames.is_empty()
    }

    /// Copy the oldest `min(len, dst.len())` bytes out, advancing the head.
    pub(super) fn drain_into(&mut self, dst: &mut [u8]) -> usize {
        let n = self.len.min(dst.len());
        let first = (self.buf.len() - self.head).min(n);
        dst[..first].copy_from_slice(&self.buf[self.head..self.head + first]);
        if n > first {
            dst[first..n].copy_from_slice(&self.buf[..n - first]);
        }
        self.head = (self.head + n) % self.buf.len();
        self.len -= n;
        self.total_out += n as u64;
        n
    }

    /// Drop `n` oldest bytes without copying them out (seqpacket truncation).
    pub(super) fn discard(&mut self, n: usize) {
        debug_assert!(n <= self.len);
        self.head = (self.head + n) % self.buf.len();
        self.len -= n;
        self.total_out += n as u64;
    }

    /// Copy `min(src.len(), free space)` bytes in after the current tail.
    pub(super) fn fill_from(&mut self, src: &[u8]) -> usize {
        let n = src.len().min(self.buf.len() - self.len);
        let tail = (self.head + self.len) % self.buf.len();
        let first = (self.buf.len() - tail).min(n);
        self.buf[tail..tail + first].copy_from_slice(&src[..first]);
        if n > first {
            self.buf[..n - first].copy_from_slice(&src[first..n]);
        }
        self.len += n;
        self.total_in += n as u64;
        n
    }
}
