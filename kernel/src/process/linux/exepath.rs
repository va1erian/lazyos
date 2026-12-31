//! Which file a program's path means once it runs: what `/proc/self/exe`
//! names. Split from [`super::path`] to keep that file under the size limit.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::fs::vfs::{FsError, Id, Path};
use crate::task;

use super::errno::fs_err;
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
    /// What it was called on the way there, first to last: the absolute path as
    /// spelled, every link gone through, and `path`. A package binds a helper
    /// to its label by path (`ipc::children`), and a link put in the helper's
    /// place, or leading to it, must not lose it the label.
    pub names: Vec<String>,
}

/// Find the program that `raw` names for the caller. One that is not there is
/// left as spelled for the open to report, or to give to a BusyBox applet.
pub(super) fn find(raw: &str) -> Result<Program, u64> {
    let id = Id::current();
    let base = if raw.starts_with('/') {
        String::new()
    } else {
        task::cwd()
    };
    let mut names = Vec::from([Path::parse(&format!("{base}/{raw}")).to_path_string()]);
    let (mut path, met) = crate::fs::abi_follow_noting(id, &base, raw).map_err(fs_err)?;
    names.extend(met);
    names.push(path.clone());
    if crate::fs::abi_stat(id, &path) == Err(FsError::NotFound) {
        let short = path.rsplit('/').next().unwrap_or("");
        let programs = [system_bin_name(&path), system_bin_name(short)];
        for program in programs.into_iter().flatten() {
            let (real, met) = crate::fs::abi_follow_noting(id, "", &program).map_err(fs_err)?;
            if crate::fs::abi_stat(id, &real).is_ok() {
                names.push(program);
                names.extend(met);
                names.push(real.clone());
                path = real;
                break;
            }
        }
    }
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
