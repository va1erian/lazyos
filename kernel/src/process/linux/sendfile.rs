//! `sendfile(2)`: a copy from one descriptor to another inside the kernel.

use crate::fs::copy::{transfer, End, MOST, PIECE};
use crate::ipc::pipe;
use crate::latency::window::poll_point;
use crate::task::{self, FdKind};
use crate::user_ptr;

use super::errno::{
    err, EAGAIN, EBADF, EFAULT, EINTR, EINVAL, EMSGSIZE, ENOMEM, EPIPE, ESPIPE, ETOOMANYREFS,
};
use super::filecopy::{self, copy_err};
use super::io::STREAM_CHUNK;

/// Most bytes put into a pipe or a socket at once: less than the smallest of
/// them holds, or a socket that keeps messages whole would refuse it.
const STREAM_PIECE: usize = 16 * 1024;

/// Where the bytes come from.
enum Source {
    File(End),
    /// A descriptor that read its whole file when it was opened.
    Snapshot(usize),
    /// A pipe or a socket: what is read of it is gone.
    Stream(usize),
}

/// Where they go.
enum Target {
    File(End),
    Terminal,
    Stream(usize),
}

/// `sendfile(out_fd, in_fd, *offset, count)`: copy up to `count` bytes. With an
/// `offset` the source is read from there, its own position stays, and the next
/// offset is stored back; only a file has one.
///
/// A source that is a stream (more than Linux takes) loses what was read of it,
/// so it goes only to a target that takes everything: a terminal or a blocking
/// stream. For any other `EINVAL` makes the caller copy by itself.
pub(super) fn sys_sendfile(out_fd: u64, in_fd: u64, offset: u64, count: u64) -> u64 {
    send(out_fd, in_fd, offset, count).unwrap_or_else(|errno| errno)
}

fn send(out_fd: u64, in_fd: u64, offset: u64, count: u64) -> Result<u64, u64> {
    let given = filecopy::start(offset)?;
    let source = Source::of(in_fd)?;
    if given.is_some() && matches!(source, Source::Stream(_)) {
        return Err(err(ESPIPE));
    }
    if given.is_some_and(|at| (at as i64) < 0) {
        return Err(err(EINVAL));
    }
    let target = Target::of(out_fd)?;
    if matches!(source, Source::Stream(_)) && !target.takes_all() {
        return Err(err(EINVAL));
    }
    let (from, to) = (given.unwrap_or_else(|| source.offset()), target.offset()?);
    let count = transfer(
        count.min(MOST),
        source.piece(),
        err(ENOMEM),
        |done, buf| source.read(from.saturating_add(done), buf),
        |done, bytes| target.write_all(to.saturating_add(done), bytes),
    )?;
    target.moved(to + count);
    match offset {
        0 => source.moved(from, count),
        at => user_ptr::try_write::<u64>(at, from + count).map_err(|_| err(EFAULT))?,
    }
    Ok(count)
}

impl Source {
    fn of(fd: u64) -> Result<Source, u64> {
        let slot = fd as usize;
        match task::fd_kind(slot) {
            // Neither a directory nor a device has bytes to give here.
            FdKind::File => match task::fd_file_meta(slot) {
                Some(meta) if meta.device || filecopy::directory(&meta) => Err(err(EINVAL)),
                _ => Ok(Source::Snapshot(slot)),
            },
            FdKind::Pipe | FdKind::Socket => Ok(Source::Stream(slot)),
            _ => match filecopy::end(fd)? {
                end if end.readable() => Ok(Source::File(end)),
                _ => Err(err(EBADF)),
            },
        }
    }

    fn offset(&self) -> u64 {
        match self {
            Source::File(end) => end.offset(),
            Source::Snapshot(fd) => task::fd_offset(*fd).unwrap_or(0),
            Source::Stream(_) => 0,
        }
    }

    fn read(&self, at: u64, buf: &mut [u8]) -> Result<usize, u64> {
        match self {
            Source::File(end) => end.read_at(at, buf).map_err(copy_err),
            Source::Snapshot(fd) => {
                let bytes = task::fd_peek_at(*fd, at, buf.len()).ok_or(err(EBADF))?;
                let count = bytes.len().min(buf.len());
                buf[..count].copy_from_slice(&bytes[..count]);
                Ok(count)
            }
            Source::Stream(fd) => task::fd_stream_read(*fd, buf).map_err(stream_error),
        }
    }

    /// How much to read at once. What a stream gave is lost if the target then
    /// fails, so little is asked of one.
    fn piece(&self) -> usize {
        match self {
            Source::Stream(_) => STREAM_CHUNK,
            _ => PIECE,
        }
    }

    /// `count` bytes were read from the descriptor's own position, `from`.
    fn moved(&self, from: u64, count: u64) {
        match self {
            Source::File(end) => end.set_offset(from + count),
            Source::Snapshot(fd) => task::fd_advance(*fd, count as usize),
            Source::Stream(_) => {}
        }
    }
}

impl Target {
    fn of(fd: u64) -> Result<Target, u64> {
        match task::fd_kind(fd as usize) {
            FdKind::Terminal => Ok(Target::Terminal),
            FdKind::Pipe | FdKind::Socket => Ok(Target::Stream(fd as usize)),
            _ => match filecopy::end(fd)? {
                end if !end.writable() => Err(err(EBADF)),
                // As on Linux.
                end if end.append() => Err(err(EINVAL)),
                end => Ok(Target::File(end)),
            },
        }
    }

    /// Whether it waits until it has taken everything.
    fn takes_all(&self) -> bool {
        match self {
            Target::File(_) => false,
            Target::Terminal => true,
            Target::Stream(fd) => task::fd_stream_nonblock(*fd) == Some(false),
        }
    }

    fn offset(&self) -> Result<u64, u64> {
        match self {
            Target::File(end) => Ok(end.offset()),
            _ => Ok(0),
        }
    }

    fn write(&self, at: u64, bytes: &[u8]) -> Result<usize, u64> {
        match self {
            Target::File(end) => end.write_at(at, bytes).map_err(copy_err),
            Target::Terminal => {
                let bytes = &bytes[..bytes.len().min(STREAM_CHUNK)];
                task::write_output(bytes);
                crate::serial::mirror(bytes);
                Ok(bytes.len())
            }
            Target::Stream(fd) => {
                let bytes = &bytes[..bytes.len().min(STREAM_PIECE)];
                task::fd_stream_write(*fd, bytes).map_err(stream_error)
            }
        }
    }

    /// Write `bytes`, all of them unless an error comes or nothing more is
    /// taken: those of a stream cannot be read a second time.
    fn write_all(&self, at: u64, bytes: &[u8]) -> Result<usize, u64> {
        let mut done = 0;
        while done < bytes.len() {
            match self.write(at + done as u64, &bytes[done..]) {
                Ok(0) => break,
                Ok(count) => done += count,
                Err(errno) if done == 0 => return Err(errno),
                Err(_) => break,
            }
            poll_point();
        }
        Ok(done)
    }

    fn moved(&self, offset: u64) {
        if let Target::File(end) = self {
            end.set_offset(offset);
        }
    }
}

/// Map a pipe/socket error to its errno (shared by `sendfile`).
fn stream_error(error: pipe::Error) -> u64 {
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
