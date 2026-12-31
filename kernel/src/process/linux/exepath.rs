//! Which file a program's path means once it runs: what `/proc/self/exe`
//! names. Split from [`super::path`] to keep that file under the size limit.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::fs::vfs::{self, FsError, Id, Path};
use crate::task;

use super::errno::{err, fs_err, ENOENT, ENOTDIR};
use super::path::{system_bin_name, system_bin_path};

/// The file [`super::path::open_executable`] reads for `path`, as an absolute path: the
/// file itself, the `/system/bin` program an applet-shaped name stands for, or
/// BusyBox for an applet alias. This is what `/proc/self/exe` names.
pub(super) fn real_exe_path(path: &str) -> String {
    let absolute = format!("/{}", path.trim_start_matches('/'));
    let exists = |candidate: &str| crate::fs::abi_stat(Id::current(), candidate).is_ok();
    if exists(&absolute) {
        return absolute;
    }
    let base = absolute.rsplit('/').next().unwrap_or("");
    for candidate in [system_bin_path(&absolute), system_bin_path(base)]
        .into_iter()
        .flatten()
    {
        if exists(&candidate) {
            return candidate;
        }
    }
    String::from(fhs::bin::BUSYBOX)
}

/// A program as `execve` finds it.
pub struct Program {
    /// Where it is, with every link followed and a short name (`/bin/rhai`)
    /// turned into the `/system/bin` file it stands for: the path every check
    /// and the open are made on.
    pub path: String,
    /// What it was called on the way there, first to last: the whole path at
    /// every link gone through, and `path`. A package binds a helper to its
    /// label by path (`ipc::children`), and a link put in the helper's place,
    /// or leading to it, must not lose it the label.
    pub names: Vec<String>,
}

/// Find the program that `raw` names for the caller. One that is not there is
/// left for the open to report, or to give to a BusyBox applet. The places are
/// [`super::path::open_executable`]'s, in its order.
pub(super) fn find(raw: &str) -> Result<Program, u64> {
    if raw.is_empty() {
        return Err(err(ENOENT));
    }
    let id = Id::current();
    let there = |path: &str| crate::fs::abi_stat(id, path).is_ok();
    let base = if raw.starts_with('/') {
        String::new()
    } else {
        task::cwd()
    };
    let (path, mut names) = crate::fs::abi_follow_noting(id, &base, raw).map_err(fs_err)?;
    names.push(path.clone());
    if vfs::asks_dir(raw) && super::path::is_made_up_file(&path) {
        return Err(err(ENOTDIR));
    }
    if crate::fs::abi_stat(id, &path) != Err(FsError::NotFound) {
        return Ok(Program { path, names });
    }
    // Behind a link, only a name the kernel makes up (`/x/sh` to `/bin/sh`) can
    // still be a program; the applet is of the name called, not of the target.
    let called = Path::parse(&format!("{base}/{raw}")).to_path_string();
    if called != path && system_bin_name(&path).is_none() {
        if system_bin_name(&called).is_none() {
            return Err(err(ENOENT));
        }
        return Ok(Program {
            path: String::from(fhs::bin::BUSYBOX),
            names,
        });
    }
    let short = path.rsplit('/').next().unwrap_or("");
    let places = match system_bin_name(&path) {
        Some(program) => [Some(program), None],
        None => [Some(format!("/{short}")), system_bin_name(short)],
    };
    let mut broken = false;
    for place in places.into_iter().flatten() {
        let (real, met) = crate::fs::abi_follow_noting(id, "", &place).map_err(fs_err)?;
        if there(&real) {
            names.push(place);
            names.extend(met);
            names.push(real.clone());
            return Ok(Program { path: real, names });
        }
        broken |= there(&place);
    }
    // A link that leads nowhere is no program: the applet, as if it were not
    // there.
    let path = if broken {
        String::from(fhs::bin::BUSYBOX)
    } else {
        path
    };
    Ok(Program { path, names })
}

/// `/proc/self/exe` of the caller: the program `execve` recorded, or BusyBox
/// for a task the kernel started without one (the shell).
pub(super) fn self_exe() -> String {
    match task::linuxstate::exe() {
        Some(path) => String::from(&*path),
        None => String::from(fhs::bin::BUSYBOX),
    }
}
