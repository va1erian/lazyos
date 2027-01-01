//! Looks at a task's descriptor table, for the suites.

use crate::task::{current, Fd, FdKind, TASKS};

/// Classify `fd` in another task's descriptor table, so a test can verify
/// `fork` inheritance without switching `current()`.
pub fn fd_kind_at(slot: usize, fd: usize) -> FdKind {
    let tasks = TASKS.lock();
    match tasks[slot].as_ref().and_then(|task| task.fds.get(fd)) {
        Some(entry) => match entry {
            Fd::Pty { .. } => FdKind::Pty,
            Fd::Closed => FdKind::Closed,
            Fd::Terminal => FdKind::Terminal,
            Fd::File { .. } => FdKind::File,
            Fd::Vfs { .. } => FdKind::Vfs,
            Fd::Pipe { .. } | Fd::Fifo { .. } => FdKind::Pipe,
            Fd::Socket { .. } => FdKind::Socket,
            Fd::Event { .. } => FdKind::EventFd,
            Fd::Epoll { .. } => FdKind::Epoll,
            Fd::UnixListener { .. } => FdKind::Listener,
            Fd::Unbound { .. } => FdKind::Unbound,
            Fd::Inet { .. } => FdKind::Inet,
            Fd::Endpoint { .. } => FdKind::Endpoint,
            Fd::Memfd { .. } => FdKind::Memfd,
            Fd::Queue { .. } => FdKind::Queue,
            Fd::Watch { .. } => FdKind::Watch,
        },
        _ => FdKind::Closed,
    }
}

/// Slots in the current task's descriptor table (open or not): the bound a
/// test iterates to when it checks that every descriptor is closed.
pub fn fd_table_len() -> usize {
    TASKS.lock()[current()]
        .as_ref()
        .map_or(0, |task| task.fds.len())
}

/// Open descriptors in `slot`'s table.
pub fn fd_open_count(slot: usize) -> usize {
    TASKS.lock()[slot]
        .as_ref()
        .map_or(0, |task| task.fds.iter().count())
}

/// Whether `fd` in another task's table has `FD_CLOEXEC`.
pub fn fd_cloexec_at(slot: usize, fd: usize) -> bool {
    let tasks = TASKS.lock();
    tasks[slot]
        .as_ref()
        .and_then(|task| task.fds.flags(fd))
        .is_some_and(|flags| flags & crate::task::FD_CLOEXEC != 0)
}
