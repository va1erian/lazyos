//! Bytes through a FIFO: order, end of file, flags, readiness, whole writes,
//! and which opens share a pipe.

use super::*;
use crate::ipc::pipe::{CAPACITY, POLLERR, POLLHUP, POLLIN, POLLOUT};

pub fn carries_bytes() -> Result<(), String> {
    let data = Data::new(0)?;
    for base in BASES {
        let path = format!("{base}/p");
        fifo(&path)?;
        let (reader, writer) = both(&path)?;
        check!(read(reader, 8) == Err(errno(EAGAIN)), "{base}: empty");
        check!(
            write(writer, b"one") == 3 && write(writer, b"two") == 3,
            "write"
        );
        check!(read(reader, 4) == Ok(b"onet".to_vec()), "{base}: order");
        check!(read(writer, 4) == Err(errno(EBADF)), "{base}: wrong end");
        check!(write(reader, b"x") == errno(EBADF), "{base}: wrong end");
        check!(
            syscall(SYS_LSEEK, reader, 0, SEEK_SET, 0) == errno(ESPIPE)
                && syscall(SYS_PREAD, reader, 0, 0, 0) == errno(ESPIPE),
            "{base}: a FIFO has no offset"
        );
        check!(
            syscall(SYS_FSYNC, writer, 0, 0, 0) == errno(EINVAL),
            "fsync"
        );
        // The node holds nothing of it.
        check!(stat(&path).map(|n| n.size) == Ok(0), "{base}: size");
        // The last writer's close ends the stream after what is left in it.
        let copy = syscall(SYS_DUP, writer, 0, 0, 0);
        close(writer);
        check!(read(reader, 4) == Ok(b"wo".to_vec()), "{base}: the rest");
        check!(read(reader, 4) == Err(errno(EAGAIN)), "{base}: a dup lives");
        close(copy);
        check!(read(reader, 4) == Ok(Vec::new()), "{base}: end of file");
        // A new writer starts it again.
        let writer = end(&path, O_WRONLY)?;
        check!(write(writer, b"again") == 5, "{base}");
        check!(read(reader, 8) == Ok(b"again".to_vec()), "{base}: again");
        close(reader);
        check!(write(writer, b"x") == errno(EPIPE), "{base}: no reader");
        close(writer);
        unlink(&path)?;
    }
    nothing_open()?;
    data.check_clean()
}

pub fn open_flags() -> Result<(), String> {
    let data = Data::new(0)?;
    for base in BASES {
        let path = format!("{base}/p");
        fifo(&path)?;
        let alone = open_error(&path, O_WRONLY | O_NONBLOCK);
        check!(alone == errno(ENXIO), "{base}: nobody reads: {alone:#x}");
        nothing_open()?;
        let got = open_error(&path, O_RDONLY | O_DIRECTORY);
        check!(got == errno(ENOTDIR), "{base}: O_DIRECTORY: {got:#x}");
        let got = open_error(&path, O_RDWR | O_CREAT | O_EXCL);
        check!(got == errno(EEXIST), "{base}: O_EXCL: {got:#x}");
        // Both ways never waits, and talks to itself.
        let own = end(&path, O_RDWR | O_CREAT | O_TRUNC | O_APPEND)?;
        check!(write(own, b"self") == 4, "{base}: to itself");
        check!(read(own, 8) == Ok(b"self".to_vec()), "{base}: from itself");
        let flags = syscall(SYS_FCNTL, own, F_GETFL, 0, 0);
        check!(flags & 3 == O_RDWR, "{base}: F_GETFL {flags:#o}");
        // Through a link, and with the other side there, nothing waits.
        make("p", &format!("{base}/l"))?;
        let writer = end(&format!("{base}/l"), O_WRONLY)?;
        check!(write(writer, b"link") == 4, "{base}: through a link");
        check!(read(own, 8) == Ok(b"link".to_vec()), "{base}");
        close(writer);
        close(own);
        unlink(&format!("{base}/l"))?;
        unlink(&path)?;
    }
    nothing_open()?;
    data.check_clean()
}

/// `O_NONBLOCK` is one open's own, and shared by its duplicates.
pub fn nonblock() -> Result<(), String> {
    let data = Data::new(0)?;
    fifo("/tmp/p")?;
    let (one, writer) = both("/tmp/p")?;
    let two = end("/tmp/p", O_RDONLY)?;
    let copy = syscall(SYS_DUP, two, 0, 0, 0);
    let flag = |fd| syscall(SYS_FCNTL, fd, F_GETFL, 0, 0) & O_NONBLOCK != 0;
    check!(flag(one) && !flag(two) && !flag(copy), "as opened");
    syscall(SYS_FCNTL, copy, F_SETFL, O_NONBLOCK, 0);
    syscall(SYS_FCNTL, one, F_SETFL, 0, 0);
    check!(!flag(one) && flag(two) && flag(copy), "after F_SETFL");
    check!(read(two, 1) == Err(errno(EAGAIN)), "the flag is obeyed");
    for fd in [one, two, copy, writer] {
        close(fd);
    }
    unlink("/tmp/p")?;
    nothing_open()?;
    data.check_clean()
}

pub fn poll() -> Result<(), String> {
    let data = Data::new(0)?;
    fifo("/tmp/p")?;
    let reader = end("/tmp/p", O_RDONLY | O_NONBLOCK)?;
    // Nobody has written yet: that is not a hang-up.
    check!(polled(reader, POLLIN) == 0, "before any writer");
    let writer = end("/tmp/p", O_WRONLY)?;
    check!(polled(writer, POLLOUT) == POLLOUT, "room");
    check!(polled(reader, POLLIN) == 0, "nothing written");
    write(writer, b"x");
    check!(polled(reader, POLLIN) == POLLIN, "data");
    read(reader, 8).map_err(|e| format!("read: {e:#x}"))?;
    close(writer);
    check!(polled(reader, POLLIN) == POLLHUP, "the writer went");
    // Another open made after that is as new as the first was.
    let late = end("/tmp/p", O_RDONLY | O_NONBLOCK)?;
    check!(polled(late, POLLIN) == 0, "a later reader");
    let writer = end("/tmp/p", O_WRONLY)?;
    check!(polled(reader, POLLIN) == 0, "a writer is back");
    close(reader);
    close(late);
    check!(polled(writer, POLLOUT) == POLLERR, "nobody reads");
    close(writer);
    unlink("/tmp/p")?;
    nothing_open()?;
    data.check_clean()
}

/// A write of `PIPE_BUF` bytes or fewer is never cut in two, for a FIFO and
/// for `pipe(2)`, and `POLLOUT` promises room for one.
pub fn atomic_writes() -> Result<(), String> {
    let data = Data::new(0)?;
    fifo("/tmp/p")?;
    let (reader, writer) = both("/tmp/p")?;
    syscall(SYS_FCNTL, writer, F_SETFL, O_NONBLOCK, 0);
    let mut ends = [0i32; 2];
    check!(
        syscall(SYS_PIPE, ends.as_mut_ptr() as u64, 0, 0, 0) == 0,
        "pipe"
    );
    let pipe = ends.map(|fd| fd as u64);
    syscall(SYS_FCNTL, pipe[1], F_SETFL, O_NONBLOCK, 0);
    for (reader, writer) in [(reader, writer), (pipe[0], pipe[1])] {
        let record = [7u8; 3000];
        let mut whole = 0;
        loop {
            let got = write(writer, &record);
            if got == errno(EAGAIN) {
                break;
            }
            check!(got == 3000, "a write was cut to {got}");
            whole += 3000;
        }
        check!(CAPACITY - whole < 3000, "stopped at {whole}");
        check!(polled(writer, POLLOUT) == 0, "no room for PIPE_BUF");
        // A smaller one still fits, and a larger one may go in part.
        check!(write(writer, &[1; 100]) == 100, "a small one");
        let left = CAPACITY - whole - 100;
        check!(read(reader, 4096 - left).is_ok(), "make room for 4096");
        check!(polled(writer, POLLOUT) == POLLOUT, "room for PIPE_BUF");
        check!(write(writer, &[2; 9000]) == 4096, "a large one in part");
    }
    for fd in [reader, writer, pipe[0], pipe[1]] {
        close(fd);
    }
    unlink("/tmp/p")?;
    nothing_open()?;
    data.check_clean()
}

/// So is a `writev`, which is how C programs write a line.
pub fn atomic_writev() -> Result<(), String> {
    const SYS_WRITEV: u64 = 20;
    let data = Data::new(0)?;
    fifo("/tmp/p")?;
    let (reader, writer) = both("/tmp/p")?;
    syscall(SYS_FCNTL, writer, F_SETFL, O_NONBLOCK, 0);
    let (head, body) = ([1u8; 1000], [2u8; 3000]);
    let vector = [
        [head.as_ptr() as u64, 1000],
        [0, 0],
        [body.as_ptr() as u64, 3000],
    ];
    let send = || syscall(SYS_WRITEV, writer, vector.as_ptr() as u64, 3, 0);
    let mut sent = 0;
    while sent < CAPACITY {
        match send() {
            4000 => sent += 4000,
            got if got == errno(EAGAIN) => break,
            got => return Err(format!("a vector was cut to {got:#x}")),
        }
    }
    check!(CAPACITY - sent < 4000, "stopped at {sent}");
    for _ in 0..sent / 4000 {
        let got = read(reader, 4000).map_err(|e| format!("read: {e:#x}"))?;
        check!(got[..1000] == head && got[1000..] == body, "mixed");
    }
    close(reader);
    check!(send() == errno(EPIPE), "nobody reads");
    close(writer);
    unlink("/tmp/p")?;
    nothing_open()?;
    data.check_clean()
}

/// `O_CLOEXEC` is kept, and `O_PATH` neither waits nor counts as an end.
pub fn cloexec_and_o_path() -> Result<(), String> {
    let data = Data::new(0)?;
    fifo("/tmp/p")?;
    let flag = |fd| syscall(SYS_FCNTL, fd, F_GETFD, 0, 0);
    let kept = end("/tmp/p", O_RDWR | O_CLOEXEC)?;
    let plain = end("/tmp/p", O_RDWR)?;
    check!(flag(kept) == 1 && flag(plain) == 0, "close on exec");
    close(kept);
    close(plain);
    let writer = end("/tmp/p", O_RDWR)?;
    check!(write(writer, b"stale") == 5, "write");
    let look = end("/tmp/p", O_PATH | O_CLOEXEC)?;
    // What was in the FIFO went with the last end, whoever looks on.
    close(writer);
    nothing_open()?;
    check!(
        open_error("/tmp/p", O_WRONLY | O_NONBLOCK) == errno(ENXIO),
        "O_PATH counts as a reader"
    );
    check!(read(look, 1) == Err(errno(EBADF)), "a read through it");
    check!(write(look, b"x") == errno(EBADF), "a write through it");
    check!(polled(look, POLLIN | POLLOUT) == 0, "poll");
    const SYS_EPOLL_CREATE1: u64 = 291;
    const SYS_EPOLL_CTL: u64 = 233;
    let epoll = syscall(SYS_EPOLL_CREATE1, 0, 0, 0, 0);
    let event = [0u8; 16];
    let added = syscall(SYS_EPOLL_CTL, epoll, 1, look, event.as_ptr() as u64);
    check!(added == errno(EBADF), "epoll: {added:#x}");
    close(epoll);
    let status = syscall(SYS_FCNTL, look, F_GETFL, 0, 0);
    check!(status == O_PATH, "F_GETFL {status:#o}");
    let mut stat = [0u8; 144];
    check!(
        syscall(SYS_FSTAT, look, stat.as_mut_ptr() as u64, 0, 0) == 0
            && u32::from_le_bytes([stat[24], stat[25], stat[26], stat[27]]) & S_IFMT == S_IFIFO,
        "fstat"
    );
    close(look);
    unlink("/tmp/p")?;
    nothing_open()?;
    data.check_clean()
}

/// Two names of one node share a pipe; a new node of the old name, with the
/// old inode number, does not.
pub fn one_file_one_pipe() -> Result<(), String> {
    let data = Data::new(0)?;
    for base in BASES {
        let (a, b) = (format!("{base}/a"), format!("{base}/b"));
        fifo(&a)?;
        check!(two(SYS_LINK, &a, &b) == 0, "{base}: link");
        let old = end(&a, O_RDONLY | O_NONBLOCK)?;
        let writer = end(&b, O_WRONLY)?;
        check!(write(writer, b"both") == 4, "{base}");
        check!(read(old, 8) == Ok(b"both".to_vec()), "{base}: two names");
        let ino = stat(&a).map(|n| n.ino);
        unlink(&a)?;
        unlink(&b)?;
        fifo(&a)?;
        let reused = stat(&a).map(|n| n.ino) == ino;
        check!(reused == (base == "/data"), "{base}: the number");
        let new = end(&a, O_RDONLY | O_NONBLOCK)?;
        check!(write(writer, b"old") == 3, "{base}: the old one goes on");
        check!(
            read(new, 8) == Ok(Vec::new()),
            "{base}: reached the new one"
        );
        check!(read(old, 8) == Ok(b"old".to_vec()), "{base}: lost");
        check!(fifo::live() == 2, "{base}: {} FIFOs", fifo::live());
        for fd in [old, new, writer] {
            close(fd);
        }
        unlink(&a)?;
    }
    nothing_open()?;
    data.check_clean()
}

pub fn fstat_after_unlink() -> Result<(), String> {
    let data = Data::new(0)?;
    for base in BASES {
        let path = format!("{base}/p");
        fifo(&path)?;
        let want = stat(&path).map_err(|e| format!("stat: {e:#x}"))?;
        let fd = end(&path, O_RDWR)?;
        let fields = |fd| {
            let mut stat = [0u8; 144];
            let ret = syscall(SYS_FSTAT, fd, stat.as_mut_ptr() as u64, 0, 0);
            let word = |at: usize| {
                stat[at..at + 8]
                    .iter()
                    .rev()
                    .fold(0, |n, &b| n << 8 | u64::from(b))
            };
            (ret, word(8), word(16), word(24) as u32)
        };
        check!(fields(fd) == (0, want.ino, 1, want.mode), "{base}: open");
        check!(path_call(SYS_CHMOD, &path, 0o600) == 0, "{base}: chmod");
        check!(fields(fd).3 == S_IFIFO | 0o600, "{base}: after chmod");
        unlink(&path)?;
        check!(fields(fd) == (0, want.ino, 0, want.mode), "{base}: no name");
        check!(write(fd, b"x") == 1, "{base}: it still works");
        close(fd);
    }
    nothing_open()?;
    data.check_clean()
}
