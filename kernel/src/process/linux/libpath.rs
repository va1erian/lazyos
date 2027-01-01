//! Where Linux programs look for shared objects: `/lib/<name>`,
//! `/usr/lib/<name>`, `/usr/local/lib/<name>` and `/lib64/<name>` (musl's
//! default `ld.so` search path, glibc's `PT_INTERP` directories).
//!
//! LazyOS keeps them in one directory, [`fhs::SYSTEM_LIB`], written by the
//! image build. A name in one of the conventional directories is served from
//! there when no file of that name exists, so the interpreter path a prebuilt
//! binary carries (`/lib/ld-musl-x86_64.so.1`) and a `dlopen("libfoo.so")`
//! search both find it without links on the volume.
//!
//! Names are used as typed: the volume is case-sensitive and nothing here
//! folds case.

use alloc::format;
use alloc::string::String;

use crate::fs::vfs::{FileKind, FsError, Id, Last};
use crate::process::image::VfsFile;

use super::abi::O_NOFOLLOW;
use super::cwd::user_path;
use super::path::{O_CREAT, O_EXCL};

/// The `/system/lib` path a name in a conventional library directory stands
/// for: one path component, so `/lib/../etc/passwd` is nothing.
pub(super) fn system_lib_path(path: &str) -> Option<String> {
    let name = fhs::system::LIB_ALIAS_DIRS
        .iter()
        .find_map(|dir| path.strip_prefix(dir)?.strip_prefix('/'))?;
    if name.is_empty() || name.contains('/') || name == "." || name == ".." {
        return None;
    }
    Some(format!("{}/{name}", fhs::SYSTEM_LIB))
}

/// The file `path` stands for when no file of that name exists but its
/// `/system/lib` counterpart does.
pub(super) fn alias(path: &str) -> Option<String> {
    let target = system_lib_path(path)?;
    let id = Id::current();
    match crate::fs::abi_stat(id, path) {
        Err(FsError::NotFound) => {}
        _ => return None,
    }
    // It may be a link itself (`libfoo.so` to `libfoo.so.1`).
    let real = crate::fs::abi_follow(id, "/", &target, Last::Follow).ok()?;
    crate::fs::abi_stat(id, &real)
        .ok()
        .filter(|meta| meta.kind == FileKind::File)
        .map(|_| real)
}

/// Open the program interpreter a `PT_INTERP` names, as the caller may read
/// it: the file at `path`, through links as any program's own path, else its
/// `/system/lib` counterpart.
pub(crate) fn open_interpreter(path: &str) -> Result<VfsFile, FsError> {
    let id = Id::current();
    let path = crate::fs::abi_follow(id, "/", path, Last::Follow)?;
    let real = alias(&path).unwrap_or(path);
    // Like `execve` of the program itself: the interpreter must be
    // readable and executable by the caller.
    VfsFile::abi_for(id, &real, crate::fs::vfs::READ | crate::fs::vfs::EXECUTE)
}

/// [`super::path::open_named`], with a shared object looked up in a
/// conventional library directory found in `/system/lib` (only to read: a
/// create or write open of such a name is its own file). The WASI
/// personality opens without it: a WASI path names what it says, never a
/// file outside the directory descriptor it was resolved under.
pub(super) fn open_path(path: &str, flags: u64, mode: u64) -> u64 {
    use super::path::{O_ACCMODE, O_CREAT, O_TRUNC};
    let aliased = if flags & (O_ACCMODE | O_CREAT | O_TRUNC) == 0 {
        alias(path)
    } else {
        None
    };
    let path = aliased.as_deref().unwrap_or(path);
    super::path::open_named(path, flags, mode, super::fifos::open)
}

/// `openat(dirfd, path, flags, mode)`.
pub(super) fn sys_openat(dirfd: u64, path: u64, flags: u64, mode: u64) -> u64 {
    let last = if flags & (O_CREAT | O_EXCL) == O_CREAT | O_EXCL {
        Last::New // a link that is there is `EEXIST`, wherever it leads
    } else if flags & O_NOFOLLOW != 0 {
        Last::Keep
    } else {
        Last::Follow
    };
    match user_path(dirfd, path, last) {
        Ok(path) => open_path(&path, flags, mode),
        Err(code) => code,
    }
}
