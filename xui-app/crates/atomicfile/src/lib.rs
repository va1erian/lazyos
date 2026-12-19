#![forbid(unsafe_code)]

//! The one atomic file write of the desktop apps.
//!
//! A reader of the target sees the old bytes or the new ones, never half a
//! file. The temp file is created exclusively next to the target (so the
//! rename stays on one filesystem and a planted link at a guessed name is
//! never followed), private (mode 0600) until it has the target's permissions,
//! written, and renamed over the target. A target that is a symlink is
//! refused: LazyOS never writes through a link.
//!
//! [`write`] is write-back, like every other write on LazyOS (the block cache
//! commits within seconds): for settings, caches and history. [`write_durable`]
//! also syncs the file before the rename and the directory after it, so a
//! power cut cannot leave the new name on empty data: for a document the user
//! saved.
//!
//! On any failure the temp file is removed and the original is untouched.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// How many temp names a write tries before giving up.
const TEMP_TRIES: usize = 8;

/// Writes `bytes` to `path` atomically, leaving the disk write to the cache
/// (see the module docs).
pub fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_with(path, bytes, false)
}

/// [`write`] that has the bytes and the rename on the disk when it returns:
/// a user's document. Slow (two syncs); never on a UI thread.
pub fn write_durable(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_with(path, bytes, true)
}

fn write_with(path: &Path, bytes: &[u8], durable: bool) -> io::Result<()> {
    let permissions = match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "refusing to write through a symlink",
            ));
        }
        Ok(meta) => Some(meta.permissions()),
        Err(_) => None,
    };
    let (temp, mut file) = create_temp(path)?;
    let result = permissions
        .map_or(Ok(()), |permissions| keep_permissions(&file, permissions))
        .and_then(|()| file.write_all(bytes))
        .and_then(|()| file.flush())
        .and_then(|()| if durable { file.sync_all() } else { Ok(()) });
    drop(file);
    let result = result.and_then(|()| fs::rename(&temp, path));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
        return result;
    }
    if durable {
        sync_dir(path);
    }
    Ok(())
}

/// Gives the replacement the old file's permissions. WASI cannot set them
/// (std answers `Unsupported`): there the replacement keeps the mode LazyOS
/// creates a WASI program's files with, 0600, rather than failing the save.
fn keep_permissions(file: &fs::File, permissions: fs::Permissions) -> io::Result<()> {
    match file.set_permissions(permissions) {
        Err(error) if cfg!(target_os = "wasi") && error.kind() == io::ErrorKind::Unsupported => {
            Ok(())
        }
        other => other,
    }
}

/// A fresh temp file beside `target`. The name is only a guess at a free one:
/// `create_new` refuses whatever already sits there and the next is tried.
fn create_temp(target: &Path) -> io::Result<(PathBuf, fs::File)> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut last = None;
    for _ in 0..TEMP_TRIES {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let mut name = target
            .file_name()
            .map(|n| n.to_os_string())
            .unwrap_or_default();
        name.push(format!(".tmp-{}-{n}", std::process::id()));
        let temp = target.with_file_name(name);
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        // WASI has no modes: LazyOS creates a WASI program's files 0600.
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        match options.open(&temp) {
            Ok(file) => return Ok((temp, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => last = Some(error),
            Err(error) => return Err(error),
        }
    }
    Err(last.unwrap_or_else(|| io::Error::other("no free temp name")))
}

/// Syncs `path`'s directory so the rename survives a power cut. Best effort:
/// a directory cannot be opened for this everywhere.
fn sync_dir(path: &Path) {
    #[cfg(any(unix, target_os = "wasi"))]
    {
        let dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        if let Ok(dir) = fs::File::open(dir) {
            let _ = dir.sync_all();
        }
    }
    #[cfg(not(any(unix, target_os = "wasi")))]
    let _ = path;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("atomicfile-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn creates_and_replaces_without_leftovers() {
        let dir = scratch("replace");
        let path = dir.join("a.txt");
        write(&path, b"one").unwrap();
        write(&path, b"two").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two");
        assert_eq!(names(&dir), ["a.txt"]);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_missing_directory_is_an_error() {
        let dir = scratch("missing");
        assert!(write(&dir.join("no/such/a.txt"), b"x").is_err());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_failed_rename_removes_the_temp() {
        let dir = scratch("fail");
        let target = dir.join("a");
        fs::create_dir(&target).unwrap();
        assert!(write(&target, b"x").is_err());
        assert_eq!(names(&dir), ["a"]);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_squatted_temp_name_is_skipped() {
        let dir = scratch("squat");
        let path = dir.join("a.txt");
        for n in 0..3 {
            let squat = dir.join(format!("a.txt.tmp-{}-{n}", std::process::id()));
            fs::write(squat, b"mine").unwrap();
        }
        write(&path, b"ok").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"ok");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn the_durable_write_replaces_too() {
        let dir = scratch("durable");
        let path = dir.join("a.txt");
        write_durable(&path, b"one").unwrap();
        write_durable(&path, b"two").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two");
        assert_eq!(names(&dir), ["a.txt"]);
        let _ = fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_new_file_is_private_and_an_old_one_keeps_its_mode() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("mode");
        let path = dir.join("new");
        write(&path, b"x").unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        write(&path, b"y").unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o644
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_target_is_refused_and_permissions_are_kept() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let dir = scratch("link");
        let real = dir.join("real");
        fs::write(&real, b"r").unwrap();
        symlink(&real, dir.join("link")).unwrap();
        let error = write(&dir.join("link"), b"x").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(fs::read(&real).unwrap(), b"r");
        fs::set_permissions(&real, fs::Permissions::from_mode(0o640)).unwrap();
        write(&real, b"n").unwrap();
        let mode = fs::metadata(&real).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o640);
        let _ = fs::remove_dir_all(dir);
    }
}
