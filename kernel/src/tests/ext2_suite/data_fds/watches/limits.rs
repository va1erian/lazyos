//! What one watcher and one user may take.

use super::*;
use crate::fs::watch::{
    ATTRIB, CREATE, DELETE, EVENT_BYTES_MAX, IGNORED, MODIFY, OVERFLOW, WATCH_BYTES_MAX,
};

/// Events past the limit are lost, and the watcher is told once.
pub fn overflow() -> Result<(), String> {
    on_both(|dir| {
        let path = format!("{dir}/file");
        put(&path, b"")?;
        let fd = watcher()?;
        let wd = mark(fd, &path, MODIFY | ATTRIB)?;
        for round in 0..EVENTS_MAX {
            // Two kinds in turn, so none is the same as the last.
            let ret = match round % 2 {
                0 => path_call(SYS_TRUNCATE, &path, 1),
                _ => path_call(SYS_CHMOD, &path, 0o600),
            };
            check!(ret == 0, "round {round}: {ret:#x}");
        }
        // Too many; the end of the watch is lost as well.
        for _ in 0..3 {
            check!(path_call(SYS_TRUNCATE, &path, 1) == 0, "truncate");
            check!(path_call(SYS_CHMOD, &path, 0o600) == 0, "chmod");
        }
        check!(syscall(SYS_REMOVE, fd, wd as u64, 0, 0) == 0, "remove");
        let got = told(fd)?;
        check!(got.len() == EVENTS_MAX + 1, "{} events", got.len());
        let last = got.last().cloned();
        check!(last == Some((-1, OVERFLOW, 0, String::new())), "{last:x?}");
        let others = got[..EVENTS_MAX].iter().all(|event| event.0 == wd);
        check!(others, "lost twice");
        // With room again, it goes on.
        let wd = mark(fd, &path, MODIFY)?;
        check!(path_call(SYS_TRUNCATE, &path, 0) == 0, "truncate");
        expect(fd, "after", &[(wd, MODIFY, "")])?;
        close(fd);
        Ok(())
    })
}

/// Long names count by their bytes.
pub fn long_names() -> Result<(), String> {
    on_both(|dir| {
        let fd = watcher()?;
        mark(fd, dir, CREATE | DELETE)?;
        let path = format!("{dir}/{}", "n".repeat(255));
        let fits = EVENT_BYTES_MAX / 255 + 1;
        for _ in 0..fits / 2 {
            put(&path, b"")?;
            unlink(&path)?;
        }
        let got = told(fd)?;
        let bytes: usize = got.iter().map(|event| event.3.len()).sum();
        check!(
            got.last().map(|event| event.1) == Some(OVERFLOW) && bytes <= EVENT_BYTES_MAX,
            "{} events, {bytes} bytes",
            got.len()
        );
        close(fd);
        Ok(())
    })
}

/// A user has so many watchers and watches, and gets them back.
pub fn shares() -> Result<(), String> {
    let data = Data::new(0)?;
    // Long paths use the bytes up long before the number.
    const FILES: usize = 24;
    let mut dir = String::from("/tmp");
    for _ in 0..12 {
        dir = format!("{dir}/{}", "d".repeat(250));
        mkdir(&dir)?;
    }
    for file in 0..FILES {
        put(&format!("{dir}/{file}"), b"")?;
    }
    let mut fds = Vec::new();
    for _ in 0..INSTANCES_MAX {
        fds.push(watcher()?);
    }
    let over = syscall(SYS_INIT, 0, 0, 0, 0);
    check!(over == errno(EMFILE), "one more: {over:#x}");
    // Another user has their own.
    as_user(Cred {
        uid: 1000,
        gid: 1000,
        ..Cred::ROOT
    });
    let theirs = watcher();
    if let Ok(fd) = theirs {
        close(fd);
    }
    as_user(Cred::ROOT);
    theirs?;
    let mut marked = Vec::new();
    let refused = 'full: loop {
        let path = format!("{dir}/{}", marked.len() / fds.len());
        for &fd in &fds {
            let wd = add(fd, &path, IGNORED | MODIFY);
            if wd as i64 <= 0 {
                break 'full wd;
            }
            marked.push((fd, wd));
        }
        check!(marked.len() < FILES * fds.len(), "no end");
    };
    check!(refused == errno(ENOSPC), "{refused:#x}");
    let (share, _) = watch::usage(0);
    check!(
        share.marks == marked.len() && share.bytes <= WATCH_BYTES_MAX,
        "{share:?} for {}",
        marked.len()
    );
    // One given back is one to have.
    let (fd, wd) = marked[0];
    check!(syscall(SYS_REMOVE, fd, wd, 0, 0) == 0, "remove");
    mark(fd, &format!("{dir}/0"), MODIFY)?;
    for fd in fds {
        close(fd);
    }
    nothing_left()?;
    data.check_clean()
}

/// Watches whose directory goes to a longer path cost what that costs: those
/// that are too much end, and the others follow.
pub fn moved_deeper() -> Result<(), String> {
    const FILES: usize = 24;
    let data = Data::new(0)?;
    mkdir("/tmp/short")?;
    for file in 0..FILES {
        put(&format!("/tmp/short/{file}"), b"")?;
    }
    let mut deep = String::from("/tmp");
    for _ in 0..12 {
        deep = format!("{deep}/{}", "d".repeat(250));
        mkdir(&deep)?;
    }
    let mut fds = Vec::new();
    for _ in 0..INSTANCES_MAX {
        let fd = watcher()?;
        for file in 0..FILES {
            mark(fd, &format!("/tmp/short/{file}"), MODIFY)?;
        }
        fds.push(fd);
    }
    let marks = FILES * INSTANCES_MAX;
    let before = watch::usage(0).0;
    check!(before.marks == marks, "{before:?}");
    let moved = format!("{deep}/short");
    check!(two(SYS_RENAME, "/tmp/short", &moved) == 0, "rename");
    let after = watch::usage(0).0;
    check!(
        after.bytes <= WATCH_BYTES_MAX && after.bytes > WATCH_BYTES_MAX - 4096,
        "{after:?}"
    );
    for file in 0..FILES {
        check!(
            path_call(SYS_TRUNCATE, &format!("{moved}/{file}"), 1) == 0,
            "truncate"
        );
    }
    let (mut ended, mut followed) = (0, 0);
    for &fd in &fds {
        for event in told(fd)? {
            match event.1 {
                IGNORED => ended += 1,
                MODIFY => followed += 1,
                _ => return Err(format!("{event:x?}")),
            }
        }
    }
    check!(
        followed == after.marks && ended + followed == marks && ended > 0,
        "{ended} ended and {followed} followed, of {marks}"
    );
    // Back at a short path, those left cost little again.
    check!(two(SYS_RENAME, &moved, "/tmp/short") == 0, "rename back");
    let back = watch::usage(0).0;
    let each = before.bytes / before.marks;
    check!(
        back.marks == after.marks && back.bytes <= back.marks * (each + 1),
        "{back:?}, of {before:?}"
    );
    for fd in fds {
        close(fd);
    }
    nothing_left()?;
    data.check_clean()
}

/// A file unlinked while open keeps its watch to its last close, also when its
/// user has all the watches there may be.
pub fn unlinked_at_the_limit() -> Result<(), String> {
    let data = Data::new(0)?;
    mkdir("/tmp/w")?;
    put("/tmp/w/a", b"")?;
    let file = open("/tmp/w/a", O_RDONLY);
    let fd = watcher()?;
    let wd = mark(fd, "/tmp/w/a", watch::DELETE_SELF)?;
    let mut others = Vec::new();
    for _ in 1..INSTANCES_MAX {
        others.push(watcher()?);
    }
    // Long names first, then one as long as there is room for.
    let left = || WATCH_BYTES_MAX - watch::usage(0).0.bytes;
    const COST: usize = 64 + "/tmp/w/".len();
    for file in 0.. {
        let len = left().saturating_sub(COST).min(250);
        if len < 4 {
            break;
        }
        let path = format!("/tmp/w/{file:0len$}");
        mkdir(&path)?;
        for &other in &others {
            if left() >= COST + len {
                mark(other, &path, MODIFY)?;
            }
        }
    }
    check!(left() < COST + 4, "{} bytes left", left());
    unlink("/tmp/w/a")?;
    expect(fd, "unlinked", &[])?;
    close(file);
    expect(
        fd,
        "closed",
        &[(wd, watch::DELETE_SELF, ""), (wd, IGNORED, "")],
    )?;
    close(fd);
    for other in others {
        close(other);
    }
    nothing_left()?;
    data.check_clean()
}
