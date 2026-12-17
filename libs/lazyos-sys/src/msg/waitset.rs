//! Notification objects and wait sets (issue #1047;
//! docs/architecture/event-rings-and-wait-sets.md).
//!
//! A **notification** is a sticky 64-bit word: a signaller ORs bits in, the
//! waiter takes the word (clearing it) and then looks at whatever the bits
//! stand for. [`notify_create`] gives two handles: the wait end, kept, and
//! the signal end, usually sent to a producer as a `Notify` field. A signal
//! fails with `-EPIPE` once no wait end is left; the word gets
//! [`NOTIFY_PEER_GONE`] when the last signal end goes, and keeps it (a take
//! leaves it; a wait set reports the item as a [`HANGUP`]).
//!
//! A **wait set** is a persistent list of items, each a source and a token
//! the caller picks: an endpoint (a message queued, or the peer closed), a
//! notification's wait end (its word set), a descriptor (what `poll` would
//! report). [`waitset_wait`] parks until an item is ready and reports the
//! ready tokens; readiness is level, so the caller consumes with the
//! source's own operation and the item stops being reported once it is
//! drained. The kernel's own doorbells ([`Doorbell`]) are notifications.

use super::{op, plain, MsgArgs, MsgResult};

/// Bit the kernel sets in a notification's word when the last signal end
/// went (the producer is gone). It stays set.
pub const NOTIFY_PEER_GONE: u64 = 1 << 63;

/// A kernel source with a doorbell ([`doorbell`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u64)]
pub enum Doorbell {
    /// This task's raw input ring has records (`inputd`).
    RawInput = 1,
    /// A key reached the display input queue (the display owner).
    DisplayKeys = 2,
    /// An application acted on an `AF_INET` socket (the attached `netd`).
    Inet = 3,
    /// A child of this process finished and waits to be reaped.
    Child = 4,
    /// One of this task's calls ended (its completion queue).
    Calls = 5,
}

/// What a wait-set item watches.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Source {
    /// An endpoint handle (needs `CALL`).
    Endpoint(u64),
    /// A notification's wait end.
    Notify(u64),
    /// A Linux descriptor of this task.
    Fd(u32),
}

impl Source {
    fn parts(self) -> (u32, u64) {
        match self {
            Source::Endpoint(handle) => (1, handle),
            Source::Notify(handle) => (2, handle),
            Source::Fd(fd) => (3, u64::from(fd)),
        }
    }
}

/// Readiness: a message is queued, the word is set, the descriptor is
/// readable.
pub const READABLE: u32 = 1;
/// Readiness: the descriptor is writable (descriptor items only).
pub const WRITABLE: u32 = 2;
/// Readiness: the peer closed, the notification is gone, the descriptor hung
/// up. Always reported.
pub const HANGUP: u32 = 4;
/// Readiness: the source cannot be checked any more (a closed descriptor).
/// Always reported.
pub const ERROR: u32 = 8;

/// One ready item a wait reported.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
#[repr(C)]
pub struct Ready {
    /// The token the item was added with.
    pub token: u64,
    /// [`READABLE`], [`WRITABLE`], [`HANGUP`], [`ERROR`].
    pub events: u32,
    reserved: u32,
}

/// A new notification object: `(wait end, signal end)`.
pub fn notify_create() -> Result<(u64, u64), i64> {
    let result = plain(op::NOTIFY_CREATE, MsgArgs::default())?;
    Ok((result.value, result.aux))
}

/// OR `bits` into the word of the object whose signal end is `handle`.
/// `-EPIPE` once nobody holds its wait end; `-EINVAL` for
/// [`NOTIFY_PEER_GONE`]. No bits is a probe: it wakes nobody and still
/// reports `-EPIPE` for a gone waiter.
pub fn notify_signal(handle: u64, bits: u64) -> Result<(), i64> {
    let args = MsgArgs {
        handle,
        txn_id: bits,
        ..MsgArgs::default()
    };
    plain(op::NOTIFY_SIGNAL, args).map(drop)
}

/// Take the word of the object whose wait end is `handle`, clearing it.
pub fn notify_take(handle: u64) -> Result<u64, i64> {
    let args = MsgArgs {
        handle,
        ..MsgArgs::default()
    };
    Ok(plain(op::NOTIFY_TAKE, args)?.value)
}

/// The word of the object whose wait end is `handle`, left as it is.
pub fn notify_peek(handle: u64) -> Result<u64, i64> {
    let args = MsgArgs {
        handle,
        flags: op::NOTIFY_PEEK,
        ..MsgArgs::default()
    };
    Ok(plain(op::NOTIFY_TAKE, args)?.value)
}

/// A wait end of this task's doorbell for `source`. `-EACCES` when this
/// task does not own the source.
pub fn doorbell(source: Doorbell) -> Result<u64, i64> {
    let args = MsgArgs {
        txn_id: source as u64,
        ..MsgArgs::default()
    };
    Ok(plain(op::DOORBELL, args)?.value)
}

/// A new, empty wait set.
pub fn waitset_create() -> Result<u64, i64> {
    Ok(plain(op::WAITSET_CREATE, MsgArgs::default())?.value)
}

fn control(set: u64, op_code: u32, source: Source, token: u64, interest: u32) -> Result<(), i64> {
    let (kind, number) = source.parts();
    let mut block = [0u8; 32];
    block[0..4].copy_from_slice(&op_code.to_le_bytes());
    block[4..8].copy_from_slice(&kind.to_le_bytes());
    block[8..16].copy_from_slice(&number.to_le_bytes());
    block[16..24].copy_from_slice(&token.to_le_bytes());
    block[24..28].copy_from_slice(&interest.to_le_bytes());
    let args = MsgArgs {
        handle: set,
        parcel_ptr: block.as_ptr() as u64,
        parcel_len: block.len() as u64,
        ..MsgArgs::default()
    };
    let mut result = MsgResult::default();
    // SAFETY: `args` points at `block`, which lives for the call and which
    // the kernel only reads.
    unsafe { super::messenger(op::WAITSET_CTL, &args, &mut result) }
}

/// Add item `token` watching `source` to `set`; `interest` is [`READABLE`]
/// and/or [`WRITABLE`] (0 means readable). `-EEXIST` for a token already
/// there, `-ENOSPC` for a full set.
pub fn waitset_add(set: u64, source: Source, token: u64, interest: u32) -> Result<(), i64> {
    control(set, 1, source, token, interest)
}

/// Change item `token`'s interest.
pub fn waitset_modify(set: u64, token: u64, interest: u32) -> Result<(), i64> {
    control(set, 2, Source::Endpoint(0), token, interest)
}

/// Remove item `token`.
pub fn waitset_remove(set: u64, token: u64) -> Result<(), i64> {
    control(set, 3, Source::Endpoint(0), token, 0)
}

/// Park on `set` until an item is ready or `deadline_ns` (absolute
/// [`crate::time::monotonic_ns`]; `None` waits for ever, a past one only
/// looks) passes; fills `out` from the front and returns how many.
/// `-ETIMEDOUT` at the deadline, `-ECANCELED` for a signal to take.
pub fn waitset_wait(set: u64, out: &mut [Ready], deadline_ns: Option<u64>) -> Result<usize, i64> {
    let args = MsgArgs {
        handle: set,
        buf_ptr: out.as_mut_ptr() as u64,
        buf_cap: core::mem::size_of_val(out) as u64,
        // 0 is "no deadline" on the wire: a past deadline of 0 is 1.
        deadline: deadline_ns.map_or(0, |ns| ns.max(1)),
        ..MsgArgs::default()
    };
    let mut result = MsgResult::default();
    // SAFETY: `args` points at `out`, exclusively borrowed for the call; the
    // kernel writes at most `buf_cap` bytes of 16-byte `Ready` records,
    // which are plain integers.
    unsafe { super::messenger(op::WAITSET_WAIT, &args, &mut result) }?;
    Ok((result.value as usize).min(out.len()))
}

/// Close a notification end or a wait set.
pub fn close_handle(handle: u64) -> Result<(), i64> {
    let args = MsgArgs {
        handle,
        ..MsgArgs::default()
    };
    plain(op::CLOSE_HANDLE, args).map(drop)
}
