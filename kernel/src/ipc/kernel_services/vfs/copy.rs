//! `CopyRange`: what `copy_file_range` does, for files by path.

use libmessenger::client::Errno;
use libmessenger::server::Fault;

use super::{caller, fault, follow};
use crate::fs;
use crate::fs::copy::{self, CopyError, End};
use crate::fs::openfile::OpenFile;
use crate::fs::vfs::{self, FileKind, FsError, Last};
use crate::mem::memfd::MemfdError;

pub(super) fn range(
    source: &str,
    source_at: u64,
    target: &str,
    target_at: u64,
    length: u64,
) -> Result<u64, Fault> {
    let from = open(source, vfs::READ)?;
    let to = open(target, vfs::WRITE)?;
    copy::range(&from, source_at, &to, target_at, length).map_err(refusal)
}

/// The regular file `path` leads to, opened for `access` by the caller.
fn open(path: &str, access: u8) -> Result<End, Fault> {
    let id = caller()?;
    let place = follow(id, path, Last::Follow)?;
    // Looked at first: opening anything else has effects of its own.
    match fs::abi_stat(id, &place).map_err(fault)?.kind {
        FileKind::File => {}
        FileKind::Dir => return Err(fault(FsError::IsDir)),
        FileKind::Symlink | FileKind::Fifo => return Err(fault(FsError::Invalid)),
    }
    let (read, write) = (access & vfs::READ != 0, access & vfs::WRITE != 0);
    OpenFile::open_as(id, access, None, &place, read, write, false)
        .map(End::File)
        .map_err(fault)
}

fn refusal(error: CopyError) -> Fault {
    Fault::errno(match error {
        CopyError::Fs(error) => return fault(error),
        CopyError::NoMemory | CopyError::Memory(MemfdError::NoMemory) => Errno::NOMEM,
        CopyError::Memory(MemfdError::NoSpace) => Errno::NOSPC,
        CopyError::TooLarge | CopyError::Memory(MemfdError::TooBig) => Errno::new(27),
        CopyError::Overflow => Errno::new(75),
    })
}
