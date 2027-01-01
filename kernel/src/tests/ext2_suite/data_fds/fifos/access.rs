//! Who may open a FIFO, and what never does.

use super::*;
use crate::fs::vfs::FsError;
use crate::ipc::pipe::{Pipe, MAX_PIPES};

fn chmod(path: &str, mode: u64) -> Result<(), String> {
    check!(path_call(SYS_CHMOD, path, mode) == 0, "chmod {path}");
    Ok(())
}

/// The access bits are the file's, for each end.
pub fn permissions() -> Result<(), String> {
    let data = Data::new(0)?;
    for base in BASES {
        let path = format!("{base}/p");
        as_user(Cred::ROOT);
        fifo(&path)?;
        for (mode, may_read, may_write) in [
            (0o604, true, false),
            (0o602, false, true),
            (0o606, true, true),
            (0o660, false, false),
        ] {
            as_user(Cred::ROOT);
            chmod(&path, mode)?;
            let reader = end(&path, O_RDONLY | O_NONBLOCK)?;
            as_user(attrs::BOB);
            for (flags, may) in [
                (O_RDONLY, may_read),
                (O_WRONLY, may_write),
                (O_RDWR, may_read && may_write),
            ] {
                let got = open_error(&path, flags | O_NONBLOCK);
                let want = if may { 0 } else { errno(EACCES) };
                check!(got == want, "{base}: {mode:o}, {flags}: {got:#x}");
            }
            close(reader);
        }
        // Nobody makes one where they may not make a file.
        let got = mknod(&format!("{base}/q"), u64::from(S_IFIFO) | 0o600);
        check!(got == errno(EACCES), "{base}: bob made one: {got:#x}");
        as_user(Cred::ROOT);
        unlink(&path)?;
    }
    nothing_open()?;
    data.check_clean()
}

/// `fs.protected_fifos`: a program that means to make a file in `/tmp` does
/// not write into the FIFO somebody left under that name.
pub fn sticky_directory() -> Result<(), String> {
    let data = Data::new(0)?;
    for base in BASES {
        let dir = format!("{base}/shared");
        let path = format!("{dir}/p");
        shared_dir(&dir, 0o1777)?;
        as_user(attrs::BOB);
        fifo(&path)?;
        chmod(&path, 0o666)?;
        let reader = end(&path, O_RDWR | O_CREAT)?;
        for who in [attrs::ALICE, Cred::ROOT] {
            as_user(who);
            let got = open_error(&path, O_WRONLY | O_CREAT);
            check!(got == errno(EACCES), "{base}: {got:#x}");
            check!(open_error(&path, O_WRONLY) == 0, "{base}: meant it");
        }
        close(reader);
        as_user(Cred::ROOT);
        unlink(&path)?;
        // The directory owner's is as good as one's own.
        fifo(&path)?;
        chmod(&path, 0o666)?;
        as_user(attrs::ALICE);
        check!(open_error(&path, O_RDWR | O_CREAT) == 0, "{base}: root's");
        as_user(Cred::ROOT);
        unlink(&path)?;
        rmdir(&dir)?;
    }
    nothing_open()?;
    data.check_clean()
}

/// `fs.protected_hardlinks`: no new name for somebody else's.
pub fn hard_links() -> Result<(), String> {
    let data = Data::new(0)?;
    for base in BASES {
        let dir = format!("{base}/shared");
        let (path, other) = (format!("{dir}/p"), format!("{dir}/q"));
        shared_dir(&dir, 0o1777)?;
        as_user(attrs::BOB);
        fifo(&path)?;
        chmod(&path, 0o666)?;
        as_user(attrs::ALICE);
        let got = two(SYS_LINK, &path, &other);
        check!(got == errno(EPERM), "{base}: alice: {got:#x}");
        as_user(attrs::BOB);
        check!(two(SYS_LINK, &path, &other) == 0, "{base}: their own");
        as_user(Cred::ROOT);
        unlink(&path)?;
        unlink(&other)?;
        rmdir(&dir)?;
    }
    data.check_clean()
}

/// What reads or writes a file by its path refuses a FIFO, and neither waits
/// nor joins it.
pub fn never_opened() -> Result<(), String> {
    const NATIVE_WRITE_FILE: u64 = 17;
    let data = Data::new(0)?;
    for base in BASES {
        let path = format!("{base}/p");
        fifo(&path)?;
        let id = Id::ROOT;
        let outcomes = [
            ("read", crate::fs::abi_read(id, &path).err()),
            ("create", crate::fs::abi_create(id, &path, 0o600).err()),
            ("readdir", crate::fs::abi_readdir(id, &path).err()),
        ];
        for (what, got) in outcomes {
            check!(
                matches!(
                    got,
                    Some(FsError::Invalid | FsError::Exists | FsError::NotDir)
                ),
                "{base}: {what} gave {got:?}"
            );
        }
        nothing_open()?;
        unlink(&path)?;
    }
    // The native calls, on a table of their own.
    let vfs = crate::fs::vfs::Vfs::new();
    let fs = Arc::new(crate::fs::ramfs::RamFs::with_limits(1 << 20, 64));
    vfs.mount("/", fs, crate::fs::vfs::MountFlags::default())
        .map_err(fs_error)?;
    vfs.mkfifo(Id::ROOT, "/p", 0o666).map_err(fs_error)?;
    let previous = crate::fs::install_native_for_test(vfs);
    let name = cstr("/p");
    let wrote = crate::process::dispatch_for_test(
        NATIVE_WRITE_FILE,
        name.as_ptr() as u64,
        b"x".as_ptr() as u64,
        1,
    );
    let read = crate::fs::read("/p");
    crate::fs::restore_native_for_test(previous);
    check!(wrote == errno(EINVAL), "native write gave {wrote:#x}");
    check!(read.is_none(), "native read gave {read:?}");
    data.check_clean()
}

/// FIFOs and pipes share one budget; over it an open fails, and leaves none.
pub fn pipe_limit() -> Result<(), String> {
    let data = Data::new(0)?;
    fifo("/tmp/p")?;
    let mut pipes: Vec<_> = (0..MAX_PIPES).map_while(|_| Pipe::new()).collect();
    check!(pipes.len() == MAX_PIPES, "{} pipes", pipes.len());
    let got = open_error("/tmp/p", O_RDWR);
    check!(got == errno(ENFILE) && fifo::live() == 0, "{got:#x}");
    // Asking whether anybody reads takes no pipe.
    let got = open_error("/tmp/p", O_WRONLY | O_NONBLOCK);
    check!(got == errno(ENXIO), "nobody reads: {got:#x}");
    pipes.pop();
    check!(open_error("/tmp/p", O_RDWR) == 0, "with room again");
    drop(pipes);
    unlink("/tmp/p")?;
    nothing_open()?;
    data.check_clean()
}
