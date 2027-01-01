//! `read`/`write` and `poll`, dispatched by descriptor kind
//! ([`crate::task::FdKind`]) to a small handler per kind: terminal,
//! pipe/socket stream, regular file, or `eventfd`. The vectored forms
//! (`readv`, `writev`, ...) are in [`super::iov`].

use alloc::vec::Vec;

use crate::ipc::pipe;
use crate::task::{self, FdKind, WakeReason};
use crate::user_ptr;

use super::errno::{
    err, EAGAIN, EBADF, EFAULT, EINTR, EINVAL, EMSGSIZE, ENOMEM, ENOTCONN, EPIPE, ETOOMANYREFS,
};
use super::filerw::{read_file_bytes, write_file};
use super::scatter::{Received, Scatter};
use super::time::millis_deadline;
use super::vfsfd;

/// Bytes staged on the kernel stack per `read`/`write` call through a pipe
/// (and `sendfile`'s chunk).
pub(super) const STREAM_CHUNK: usize = 4096;
/// Most bytes one stream `read`/`write` moves: a whole `AF_INET` ring
/// (docs/performance-plan.md P4.4). Above [`STREAM_CHUNK`] the bytes are
/// staged on the heap, never borrowed across a block. A short transfer is
/// legal on a pipe, so callers that want it all loop (as `write_all` does).
const STREAM_MAX: usize = pipe::SMALL_CAPACITY;

/// A staging buffer of `want` bytes: on the stack up to [`STREAM_CHUNK`],
/// else on the heap (`None` when the heap cannot give it).
fn stage<'a>(
    stack: &'a mut [u8; STREAM_CHUNK],
    heap: &'a mut Vec<u8>,
    want: usize,
) -> Option<&'a mut [u8]> {
    if want <= STREAM_CHUNK {
        return Some(&mut stack[..want]);
    }
    heap.try_reserve_exact(want).ok()?;
    heap.resize(want, 0);
    Some(heap)
}

/// Most `pollfd` entries one `poll` may scan.
const POLL_MAX_FDS: u64 = 1024;

/// `poll(fds, nfds, timeout)`. Only stdin is pollable; park on the terminal
/// wait queue until it has input or the deadline passes (no busy loop).
pub(super) fn sys_poll(fds: u64, nfds: u64, timeout: u64) -> u64 {
    if nfds > POLL_MAX_FDS {
        return err(EINVAL);
    }
    if timeout == 0 {
        // Zero means "report readiness now" — never block.
        return scan_poll(fds, nfds);
    }
    // The timeout is an i32 count of milliseconds; negative blocks forever.
    let deadline = if (timeout as i64) < 0 {
        None
    } else {
        Some(millis_deadline(timeout))
    };
    loop {
        // Record what this scan looks at: only those objects' events wake it.
        task::poll_scan_begin();
        let ready = scan_poll(fds, nfds);
        if ready > 0 {
            return ready;
        }
        match task::wait_poll_keyed_ns(deadline) {
            WakeReason::Woken => {} // input arrived: rescan
            WakeReason::TimedOut => return 0,
            WakeReason::Interrupted => return err(EINTR),
        }
    }
}

/// One non-blocking poll pass over the user's `pollfd` array. Every open
/// descriptor kind is classified by the task layer, so pipes, sockets, files
/// and the terminal all report `POLLIN`/`POLLOUT`/`POLLHUP`/`POLLERR`/`POLLNVAL`.
pub(super) fn scan_poll(fds: u64, nfds: u64) -> u64 {
    const POLLNVAL: u16 = 0x0020;
    let mut ready = 0u64;
    for i in 0..nfds {
        // struct pollfd { i32 fd; i16 events; i16 revents; }
        // The whole 8-byte entry must fit below `u64::MAX`, so the field
        // offsets added below cannot wrap.
        let Some(entry) = i
            .checked_mul(8)
            .and_then(|off| fds.checked_add(off))
            .filter(|entry| entry.checked_add(8).is_some())
        else {
            return err(EFAULT);
        };
        let (Ok(fd), Ok(events)) = (
            user_ptr::try_read::<i32>(entry),
            user_ptr::try_read_field::<u16>(entry, 4),
        ) else {
            return err(EFAULT);
        };
        let revents = if fd < 0 {
            0
        } else {
            task::fd_poll(fd as usize, events).unwrap_or(POLLNVAL)
        };
        if revents != 0 {
            ready += 1;
        }
        if user_ptr::try_write_field::<u16>(entry, 6, revents).is_err() {
            return err(EFAULT);
        }
    }
    ready
}

pub(super) fn sys_write(fd: u64, ptr: u64, len: u64) -> u64 {
    match task::fd_kind(fd as usize) {
        FdKind::Terminal => write_terminal(ptr, len),
        FdKind::Pty => super::tty::write_pty(fd, ptr, len),
        FdKind::Pipe | FdKind::Socket => write_stream(fd, ptr, len),
        FdKind::Inet => super::inet::sys_write(fd, ptr, len),
        FdKind::File => write_file(fd, ptr, len, None),
        FdKind::Vfs => vfsfd::with_file(fd, |file| vfsfd::write(file, ptr, len)),
        FdKind::EventFd => write_eventfd(fd, ptr, len),
        FdKind::Memfd => super::memfd::with_memfd(fd, |mem| super::memfd::write(mem, ptr, len)),
        FdKind::Unbound => err(ENOTCONN),
        // Watchers are for reading.
        FdKind::Closed | FdKind::Epoll | FdKind::Listener | FdKind::Watch => err(EBADF),
        // Readiness only: messages are taken with the Messenger `recv`.
        FdKind::Endpoint => err(EINVAL),
        // Messages go through `mq_timedsend` and `mq_timedreceive`.
        FdKind::Queue => err(EINVAL),
    }
}

/// Terminal writes (`fd` 0/1/2 and `/dev/tty`): the task's console buffer and
/// the serial log, with the busybox cursor-position reply.
fn write_terminal(ptr: u64, len: u64) -> u64 {
    if len == 0 {
        return 0;
    }
    // Nothing is written from a range that is not all readable.
    if user_ptr::try_access(ptr, len as usize, false).is_err() {
        return err(EFAULT);
    }
    // A piece at a time: the mirror may let interrupts in (and other threads
    // run), so each piece is a copy, checked as it is taken.
    let mut asks_position = false;
    let mut tail = [0u8; 3];
    let written = user_ptr::try_read_pieces(ptr, len as usize, |bytes| {
        task::write_output(bytes);
        // A cursor-position report request (busybox line editing asks for
        // it), even one split across two pieces.
        asks_position |= asks_for_position(&tail, bytes);
        if let Some(last) = bytes.last_chunk::<3>() {
            tail = *last;
        }
        crate::serial::mirror(bytes);
    });
    let Ok(written) = written else {
        return err(EFAULT);
    };
    if asks_position {
        task::inject_input(b"\x1b[1;1R");
    }
    written as u64
}

/// Whether the cursor-position request `ESC [ 6 n` is in `bytes`, or starts
/// in `tail` (the last bytes of the piece before) and ends in `bytes`.
pub(crate) fn asks_for_position(tail: &[u8; 3], bytes: &[u8]) -> bool {
    const ASK: &[u8; 4] = b"\x1b[6n";
    bytes.windows(4).any(|w| w == ASK)
        || (1..4).any(|before| {
            bytes.len() >= 4 - before
                && tail[3 - before..] == ASK[..before]
                && bytes[..4 - before] == ASK[before..]
        })
}

/// Pipe/socket write: stage a chunk of user bytes, then let the stream object
/// block or report `-EPIPE`/`-EAGAIN`. A short count is legal; the caller
/// (`write_all`, busybox's `full_write`) retries.
///
/// A `SOCK_SEQPACKET` socket sends the whole call as one message: the bytes are
/// staged in one heap buffer (up to the pipe capacity, larger is `-EMSGSIZE`)
/// so framing cannot be split.
pub(super) fn write_stream(fd: u64, ptr: u64, len: u64) -> u64 {
    write_stream_opts(fd, ptr, len, false)
}

/// [`write_stream`] that never blocks when `dont_wait` (`MSG_DONTWAIT`).
pub(super) fn write_stream_opts(fd: u64, ptr: u64, len: u64, dont_wait: bool) -> u64 {
    write_stream_rights(fd, ptr, len, dont_wait, &mut None)
}

/// [`write_stream_opts`] that queues `rights` (`SCM_RIGHTS`) beside the bytes
/// it stores; they stay in `rights` when nothing was stored.
pub(super) fn write_stream_rights(
    fd: u64,
    ptr: u64,
    len: u64,
    dont_wait: bool,
    rights: &mut Option<pipe::Rights>,
) -> u64 {
    let seqpacket = task::fd_kind(fd as usize) == FdKind::Socket && task::fd_seqpacket(fd as usize);
    if len == 0 {
        // No bytes: nothing is sent, unless descriptors make an empty
        // seqpacket datagram of it (a stream drops them, as Linux does).
        if !(seqpacket && rights.is_some()) {
            return 0;
        }
        return match task::fd_stream_send_rights(fd as usize, &[], dont_wait, rights) {
            Ok(n) => n as u64,
            Err(error) => pipe_error(error),
        };
    }
    if seqpacket {
        return send_gathered(fd, &[(ptr, len)], dont_wait, rights);
    }
    let want = (len as usize).min(STREAM_MAX);
    let (mut stack, mut heap) = ([0u8; STREAM_CHUNK], Vec::new());
    let Some(buf) = stage(&mut stack, &mut heap, want) else {
        return err(ENOMEM);
    };
    if user_ptr::try_copy_from(ptr, buf).is_err() {
        return err(EFAULT);
    }
    match task::fd_stream_send_rights(fd as usize, buf, dont_wait, rights) {
        Ok(n) => n as u64,
        Err(error) => pipe_error(error),
    }
}

/// Whether `parts` must go to `fd` in one write: a pipe never mixes a vector
/// of `PIPE_BUF` bytes or fewer with another writer's.
pub(super) fn is_atomic(fd: u64, parts: &[(u64, u64)]) -> bool {
    let total = parts
        .iter()
        .fold(0u64, |sum, part| sum.saturating_add(part.1));
    total <= pipe::PIPE_BUF as u64 && task::fd_kind(fd as usize) == FdKind::Pipe
}

/// Send the user segments `parts`, in order, in one write: a short vector on a
/// pipe, or ONE message on a `SOCK_SEQPACKET` socket (what `write`, `writev` and `sendmsg` mean there: a gather never splits
/// the record). Staged in one heap buffer; over the pipe capacity is `-EMSGSIZE`.
pub(super) fn send_gathered(
    fd: u64,
    parts: &[(u64, u64)],
    dont_wait: bool,
    rights: &mut Option<pipe::Rights>,
) -> u64 {
    let mut total = 0u64;
    for &(_, len) in parts {
        total = match total.checked_add(len) {
            Some(sum) if sum <= pipe::CAPACITY as u64 => sum,
            _ => return err(EMSGSIZE),
        };
    }
    // Nothing to send is not a record (as for `write` of no bytes above); descriptors alone
    // still make an empty one.
    if total == 0 && rights.is_none() {
        return 0;
    }
    let mut buf = Vec::new();
    if buf.try_reserve_exact(total as usize).is_err() {
        return err(ENOMEM);
    }
    for &(base, len) in parts {
        // Within the reservation: the lengths sum to `total`.
        let from = buf.len();
        buf.resize(from + len as usize, 0);
        if user_ptr::try_copy_from(base, &mut buf[from..]).is_err() {
            return err(EFAULT);
        }
    }
    match task::fd_stream_send_rights(fd as usize, &buf, dont_wait, rights) {
        Ok(n) => n as u64,
        Err(error) => pipe_error(error),
    }
}

/// The errno for a failed stream call (`-errno`, as the ABI returns it).
pub(super) fn pipe_error(error: pipe::Error) -> u64 {
    match error {
        pipe::Error::WouldBlock => err(EAGAIN),
        pipe::Error::BrokenPipe => err(EPIPE),
        pipe::Error::Interrupted => err(EINTR),
        pipe::Error::MessageTooLong => err(EMSGSIZE),
        pipe::Error::TooManyRefs => err(ETOOMANYREFS),
        pipe::Error::Invalid => err(EINVAL),
        pipe::Error::BadEnd => err(EBADF),
    }
}

/// `eventfd` write: exactly one 8-byte little-endian value to add.
fn write_eventfd(fd: u64, ptr: u64, len: u64) -> u64 {
    if len != 8 {
        return err(EINVAL);
    }
    // Safety: the caller passes an 8-byte user buffer (the syscall ABI's contract).
    let value = unsafe { user_ptr::read::<u64>(ptr) };
    match task::fd_eventfd_write(fd as usize, value) {
        Ok(()) => 8,
        Err(pipe::Error::WouldBlock) => err(EAGAIN),
        Err(pipe::Error::Interrupted) => err(EINTR),
        Err(pipe::Error::Invalid) => err(EINVAL),
        Err(pipe::Error::BadEnd) => err(EBADF),
        Err(pipe::Error::BrokenPipe | pipe::Error::MessageTooLong | pipe::Error::TooManyRefs) => {
            err(EINVAL)
        }
    }
}

pub(super) fn sys_read(fd: u64, ptr: u64, len: u64) -> u64 {
    match task::fd_kind(fd as usize) {
        // A confined task reads nothing from its launcher's terminal (the
        // keystrokes of the shell the browser was started from), whichever of
        // the descriptors it was left on: end of file.
        FdKind::Terminal | FdKind::Pty if crate::ipc::confine::slot_confined(task::current()) => 0,
        FdKind::Terminal => super::tty::read_console(ptr, len),
        FdKind::Pty => super::tty::read_pty(fd, ptr, len),
        FdKind::File => read_file_bytes(fd, ptr, len),
        FdKind::Vfs => vfsfd::with_file(fd, |file| vfsfd::read(file, ptr, len)),
        FdKind::Pipe | FdKind::Socket => read_stream(fd, ptr, len),
        FdKind::Inet => super::inet::sys_read(fd, ptr, len),
        FdKind::EventFd => read_eventfd(fd, ptr, len),
        FdKind::Watch => super::inotify::read(fd, ptr, len),
        FdKind::Memfd => super::memfd::with_memfd(fd, |mem| super::memfd::read(mem, ptr, len)),
        FdKind::Unbound => err(ENOTCONN),
        FdKind::Closed | FdKind::Epoll | FdKind::Listener => err(EBADF),
        // Readiness only: messages are taken with the Messenger `recv`.
        FdKind::Endpoint => err(EINVAL),
        // Messages go through `mq_timedsend` and `mq_timedreceive`.
        FdKind::Queue => err(EINVAL),
    }
}

/// Pipe/socket read: block in the stream object until a chunk is available,
/// then copy it to the user buffer. `Ok(0)` (EOF) copies nothing.
///
/// A `SOCK_SEQPACKET` read stages one byte more than the destination holds
/// (up to the capacity): the stream layer discards the rest of an oversized
/// message, and that extra byte is how a truncation is told from an exact fit.
pub(super) fn read_stream(fd: u64, ptr: u64, len: u64) -> u64 {
    // `read` of nothing takes nothing, not even a message (Linux's
    // `sock_read_iter`); `recv` of nothing still takes one (below).
    if len == 0 {
        return 0;
    }
    read_stream_opts(fd, ptr, len, task::RecvOpts::default())
}

/// [`read_stream`] with `recv` modifiers (`MSG_DONTWAIT`, `MSG_PEEK`).
pub(super) fn read_stream_opts(fd: u64, ptr: u64, len: u64, opts: task::RecvOpts) -> u64 {
    recv_stream(fd, &Scatter::one(ptr, len), opts).result
}

/// [`read_stream_opts`] into any destination, reporting a truncated message.
pub(super) fn recv_stream(fd: u64, dest: &Scatter, opts: task::RecvOpts) -> Received {
    recv_stream_rights(fd, dest, opts, None)
}

/// [`recv_stream`] that gives the descriptors sent beside the bytes
/// (`SCM_RIGHTS`) to `sink`; with none they are closed.
pub(super) fn recv_stream_rights(
    fd: u64,
    dest: &Scatter,
    opts: task::RecvOpts,
    sink: Option<&mut Vec<crate::task::Fd>>,
) -> Received {
    let len = dest.len();
    let seqpacket = task::fd_kind(fd as usize) == FdKind::Socket && task::fd_seqpacket(fd as usize);
    // A stream has nothing to give an empty buffer; a message socket still
    // takes one message, reported truncated (as `recv`/`recvmsg` do on Linux).
    if len == 0 && !seqpacket {
        return Received::of(0);
    }
    let len = usize::try_from(len).unwrap_or(usize::MAX);
    let want = if seqpacket {
        len.saturating_add(1).min(pipe::CAPACITY)
    } else {
        len.min(STREAM_MAX)
    };
    let (mut stack, mut heap) = ([0u8; STREAM_CHUNK], Vec::new());
    let Some(buf) = stage(&mut stack, &mut heap, want) else {
        return Received::of(err(ENOMEM));
    };
    let n = match task::fd_stream_recv_rights(fd as usize, buf, opts, sink) {
        Ok(n) => n,
        Err(pipe::Error::WouldBlock) => return Received::of(err(EAGAIN)),
        Err(pipe::Error::BrokenPipe) => return Received::of(err(EPIPE)),
        Err(pipe::Error::Interrupted) => return Received::of(err(EINTR)),
        Err(pipe::Error::MessageTooLong) => return Received::of(err(EMSGSIZE)),
        Err(pipe::Error::TooManyRefs) => return Received::of(err(EINVAL)),
        Err(pipe::Error::Invalid) => return Received::of(err(EINVAL)),
        Err(pipe::Error::BadEnd) => return Received::of(err(EBADF)),
    };
    let kept = n.min(len);
    if let Err(code) = dest.copy_out(&buf[..kept]) {
        return Received::of(code);
    }
    Received {
        result: kept as u64,
        truncated: n > kept,
    }
}

/// `eventfd` read: exactly one 8-byte little-endian value. A shorter count is
/// `EINVAL`, as Linux reports.
fn read_eventfd(fd: u64, ptr: u64, len: u64) -> u64 {
    if len < 8 {
        return err(EINVAL);
    }
    match task::fd_eventfd_read(fd as usize) {
        Ok(value) => {
            // Safety: the caller passes a user buffer of at least 8 bytes (the
            // syscall ABI's contract).
            unsafe { user_ptr::write::<u64>(ptr, value) };
            8
        }
        Err(pipe::Error::WouldBlock) => err(EAGAIN),
        Err(pipe::Error::Interrupted) => err(EINTR),
        Err(pipe::Error::BadEnd) => err(EBADF),
        Err(
            pipe::Error::Invalid
            | pipe::Error::BrokenPipe
            | pipe::Error::MessageTooLong
            | pipe::Error::TooManyRefs,
        ) => err(EINVAL),
    }
}
