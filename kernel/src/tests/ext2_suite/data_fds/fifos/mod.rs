//! FIFOs (docs/architecture/fifos.md) through the Linux calls, the native
//! file calls and `os.lazy.vfs.v1`, on the ext2 `/data` volume and the `/tmp`
//! ramfs: the node, what an open waits for, whose data goes where, and soaks.

use super::symlinks::{
    as_user, make, mkdir, open_error, rmdir, shared_dir, stat, tmp_usage, two, unlink, BASES,
};
use super::*;
use crate::ipc::{fifo, pipe};

mod access;
mod node;
mod service;
mod soak;
mod stream;
mod waiting;

pub(in crate::tests) const CASES: &[(&str, Test)] = &[
    ("linux_fifo_is_a_node", node::is_a_node),
    ("linux_fifo_mknod_kinds", node::mknod_kinds),
    ("linux_fifo_refusals", node::refusals),
    ("linux_fifo_names", node::names),
    ("linux_fifo_survives_remount", node::survives_remount),
    ("linux_fifo_carries_bytes", stream::carries_bytes),
    ("linux_fifo_open_flags", stream::open_flags),
    ("linux_fifo_nonblock_is_the_opens", stream::nonblock),
    ("linux_fifo_cloexec_and_o_path", stream::cloexec_and_o_path),
    ("linux_fifo_poll", stream::poll),
    ("linux_fifo_atomic_writes", stream::atomic_writes),
    ("linux_fifo_atomic_writev", stream::atomic_writev),
    ("linux_fifo_one_file_one_pipe", stream::one_file_one_pipe),
    ("linux_fifo_fstat_after_unlink", stream::fstat_after_unlink),
    ("linux_fifo_open_waits", waiting::open_waits),
    ("linux_fifo_open_interrupted", waiting::interrupted),
    ("linux_fifo_writer_came_and_went", waiting::came_and_went),
    (
        "linux_fifo_signal_loses_no_data",
        waiting::signal_loses_no_data,
    ),
    ("linux_fifo_full_table_lets_nobody_in", waiting::full_table),
    ("linux_fifo_permissions", access::permissions),
    ("linux_fifo_sticky_directory", access::sticky_directory),
    ("linux_fifo_hard_links", access::hard_links),
    ("native_fifo_never_opened", access::never_opened),
    ("linux_fifo_pipe_limit", access::pipe_limit),
    ("vfs_service_fifo_methods", service::methods),
    ("vfs_service_fifo_refusals", service::refusals),
    ("vfs_service_fifo_as_its_caller", service::as_its_caller),
    ("linux_fifo_soak_cycles", soak::cycles),
    ("linux_fifo_soak_traffic", soak::traffic),
    ("linux_fifo_soak_waits", soak::waits),
    ("vfs_service_fifo_soak", soak::service),
];

const SYS_MKNOD: u64 = 133;
const SYS_MKNODAT: u64 = 259;
const SYS_POLL: u64 = 7;
const SYS_LINK: u64 = 86;
const SYS_RMDIR: u64 = 84;
const SYS_CHMOD: u64 = 90;
const SYS_GETDENTS64: u64 = 217;
const F_GETFD: u64 = 1;
const F_SETFL: u64 = 4;

const O_NONBLOCK: u64 = 0o4000;
const O_DIRECTORY: u64 = 0o200000;
const O_CLOEXEC: u64 = 0o2000000;
const O_PATH: u64 = 0o10000000;

const S_IFMT: u32 = 0o170000;
const S_IFIFO: u32 = 0o010000;

const EPERM: u64 = 1;
const ENXIO: u64 = 6;
const EAGAIN: u64 = 11;
const ENOTDIR: u64 = 20;
const ENFILE: u64 = 23;
const EPIPE: u64 = 32;

fn mknod(path: &str, mode: u64) -> u64 {
    path_call(SYS_MKNOD, path, mode)
}

/// Make a FIFO that must come to be.
fn fifo(path: &str) -> Result<(), String> {
    let ret = mknod(path, u64::from(S_IFIFO) | 0o666);
    check!(ret == 0, "mkfifo({path}) returned {ret:#x}");
    Ok(())
}

/// An open that must give a descriptor.
fn end(path: &str, flags: u64) -> Result<u64, String> {
    let fd = open(path, flags);
    check!(fd < 64, "open({path}, {flags:#o}) returned {fd:#x}");
    Ok(fd)
}

/// Both ends, the reader first: neither open waits.
fn both(path: &str) -> Result<(u64, u64), String> {
    Ok((end(path, O_RDONLY | O_NONBLOCK)?, end(path, O_WRONLY)?))
}

fn write(fd: u64, data: &[u8]) -> u64 {
    syscall(SYS_WRITE, fd, data.as_ptr() as u64, data.len() as u64, 0)
}

/// What a read of up to `room` bytes gives, or its raw error return.
fn read(fd: u64, room: usize) -> Result<Vec<u8>, u64> {
    let mut buf = vec![0u8; room];
    let got = syscall(SYS_READ, fd, buf.as_mut_ptr() as u64, room as u64, 0);
    if got > room as u64 {
        return Err(got);
    }
    buf.truncate(got as usize);
    Ok(buf)
}

/// The `poll` events of one descriptor, without waiting.
fn polled(fd: u64, events: u16) -> u16 {
    let mut entry = [0u8; 8];
    entry[..4].copy_from_slice(&(fd as u32).to_le_bytes());
    entry[4..6].copy_from_slice(&events.to_le_bytes());
    syscall(SYS_POLL, entry.as_mut_ptr() as u64, 1, 0, 0);
    u16::from_le_bytes([entry[6], entry[7]])
}

/// No FIFO is open and no pipe lives.
fn nothing_open() -> Result<(), String> {
    check!(
        fifo::live() == 0 && pipe::Pipe::live() == 0,
        "{} FIFOs and {} pipes are still open",
        fifo::live(),
        pipe::Pipe::live()
    );
    Ok(())
}
