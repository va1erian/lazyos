//! The FIFO methods (docs/architecture/fifos.md). Linux programs have
//! `mkfifo`, `open`, `read` and `write`; these are the same functions for a
//! program that has no such calls. A descriptor they give or take is in the
//! caller's own table, and none of them waits.

use alloc::sync::Arc;
use alloc::vec::Vec;

use libmessenger::client::Errno;
use libmessenger::server::Fault;
use messenger_generated::os_lazy_vfs_v1 as wire;

use super::{caller, fault, follow};
use crate::fs;
use crate::fs::vfs::{self, Last};
use crate::ipc::fifo::{Ends, Error, OpenFifo};
use crate::ipc::pipe::{self, PIPE_BUF};
use crate::task::{self, Fd};

pub(super) fn make(path: &str, mode: u32) -> Result<(), Fault> {
    let id = caller()?;
    let place = follow(id, path, Last::New)?;
    // `name/` asks for a directory, which a new FIFO is not.
    if vfs::asks_dir(path) {
        fs::abi_stat(id, &place).map_err(fault)?;
    }
    let mode = u16::try_from(mode)
        .ok()
        .filter(|mode| mode & !0o7777 == 0)
        .ok_or_else(|| Fault::errno(Errno::INVAL))?;
    fs::abi_mkfifo(id, &place, mode).map(drop).map_err(fault)
}

pub(super) fn open(path: &str, access: u32) -> Result<u32, Fault> {
    let (read, write, mask) = match access {
        wire::FIFO_ACCESS_READ => (true, false, vfs::READ),
        wire::FIFO_ACCESS_WRITE => (false, true, vfs::WRITE),
        wire::FIFO_ACCESS_BOTH => (true, true, vfs::READ | vfs::WRITE),
        _ => return Err(Fault::errno(Errno::INVAL)),
    };
    let ends = Ends { read, write };
    let id = caller()?;
    let place = follow(id, path, Last::Follow)?;
    let (node, meta) = fs::abi_open_fifo(id, &place, mask, false).map_err(fault)?;
    // Before anybody at the other side is let through by a call that fails.
    if !task::fd_has_room() {
        return Err(Fault::errno(Errno::MFILE));
    }
    let file = OpenFifo::open(node, meta, place, ends, true).map_err(|error| {
        Fault::errno(match error {
            Error::NoReader => Errno::NXIO,
            Error::Interrupted => Errno::INTR,
            Error::TooMany => Errno::NFILE,
        })
    })?;
    let fd = task::fd_open(Fd::Fifo { file }).ok_or_else(|| Fault::errno(Errno::MFILE))?;
    task::fd_set_cloexec(fd, true);
    u32::try_from(fd).map_err(|_| Fault::errno(Errno::MFILE))
}

pub(super) fn read(fd: u32, max: u32) -> Result<Vec<u8>, Fault> {
    let file = opened(fd)?;
    let room = usize::try_from(max).unwrap_or(PIPE_BUF).min(PIPE_BUF);
    if room == 0 {
        return Err(Fault::errno(Errno::INVAL));
    }
    let mut data = alloc::vec![0u8; room];
    let count = file.read_now(&mut data).map_err(stream_fault)?;
    data.truncate(count);
    Ok(data)
}

pub(super) fn write(fd: u32, data: &[u8]) -> Result<(), Fault> {
    let file = opened(fd)?;
    if data.len() > PIPE_BUF {
        return Err(Fault::errno(Errno::MSGSIZE));
    }
    // A write this size goes in whole or not at all.
    file.write_now(data).map(drop).map_err(stream_fault)
}

pub(super) fn close(fd: u32) -> Result<(), Fault> {
    opened(fd)?;
    task::fd_close(fd as usize);
    Ok(())
}

/// The FIFO behind the caller's descriptor `fd`; any other descriptor is not
/// this interface's business.
fn opened(fd: u32) -> Result<Arc<OpenFifo>, Fault> {
    match task::fd_clone(fd as usize) {
        Some(Fd::Fifo { ref file }) => Ok(Arc::clone(file)),
        _ => Err(Fault::errno(Errno::BADF)),
    }
}

fn stream_fault(error: pipe::Error) -> Fault {
    if error == pipe::Error::BrokenPipe {
        return Fault::refuse(Errno::PIPE, "nobody has the FIFO open for reading");
    }
    Fault::errno(match error {
        pipe::Error::WouldBlock => Errno::AGAIN,
        pipe::Error::BrokenPipe => Errno::PIPE,
        pipe::Error::BadEnd => Errno::BADF,
        pipe::Error::Interrupted => Errno::INTR,
        pipe::Error::MessageTooLong => Errno::MSGSIZE,
        pipe::Error::TooManyRefs | pipe::Error::Invalid => Errno::INVAL,
    })
}
