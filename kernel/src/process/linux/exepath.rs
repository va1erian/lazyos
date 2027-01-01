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
    // Any other refusal is for the open to report.
    let missing = |path: &str| crate::fs::abi_stat(id, path) == Err(FsError::NotFound);
    let base = if raw.starts_with('/') {
        String::new()
    } else {
        task::cwd()
    };
    let follow = |base: &str, raw: &str| {
        crate::fs::abi_follow_noting(id, base, raw, vfs::Last::Follow).map_err(fs_err)
    };
    let found = follow(&base, raw)?;
    let (path, mut names) = (found.path, found.names);
    if found.asks_dir && super::path::is_made_up_file(&path) {
        return Err(err(ENOTDIR));
    }
    names.push(path.clone());
    // The kernel's own name for the program that runs, which is opened as such.
    let own = super::procpid::as_self(&path) == "/proc/self/exe" && !found.asks_dir;
    if own || !missing(&path) {
        return Ok(Program { path, names });
    }
    if found.asks_dir {
        return Err(err(ENOENT));
    }
    let linked = Path::parse(&format!("{base}/{raw}")).to_path_string() != path;
    let short = path.rsplit('/').next().unwrap_or("");
    let places: Vec<String> = if let Some(program) = system_bin_name(&path) {
        Vec::from([program])
    } else if linked {
        // Behind a link that leads nowhere, only what the path was called in a
        // program directory counts, never the last name of the missing target.
        names
            .iter()
            .filter_map(|name| system_bin_name(name))
            .collect()
    } else {
        let root = Some(format!("/{short}"));
        root.into_iter().chain(system_bin_name(short)).collect()
    };
    let mut broken = false;
    for place in &places {
        let real = follow("", place)?;
        if !missing(&real.path) {
            names.push(place.clone());
            names.extend(real.names);
            names.push(real.path.clone());
            return Ok(Program {
                path: real.path,
                names,
            });
        }
        broken |= !missing(place);
    }
    if linked && places.is_empty() {
        return Err(err(ENOENT));
    }
    // A link that leads nowhere is no program: the applet, as if it were not
    // there. A native program's other name (`reboot`) has no file either.
    let native = names
        .iter()
        .find(|name| super::native::lookup(name).is_some());
    let path = if let (false, true, Some(name)) = (broken, linked, native) {
        name.clone()
    } else if broken || linked {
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
