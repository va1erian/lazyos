//! Which file a program's path means once it runs: what `/proc/self/exe`
//! names. Split from [`super::path`] to keep that file under the size limit.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::fs::vfs::{FsError, Id, Path};
use crate::task;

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

/// What a program is called by whoever starts it as `raw`: the absolute path
/// as spelled, with no link followed, and the `/system/bin` name it stands for
/// when nothing is there. A package binds a helper to its label under such a
/// name (`ipc::children`), and a link put in the helper's place must not lose
/// it the label, whatever file the link leads to.
pub(super) fn named(raw: &str) -> Vec<String> {
    let base = if raw.starts_with('/') {
        String::new()
    } else {
        task::cwd()
    };
    let spelled = Path::parse(&format!("{base}/{raw}")).to_path_string();
    let missing = crate::fs::abi_stat(Id::current(), &spelled) == Err(FsError::NotFound);
    let alias = system_bin_name(&spelled).filter(|_| missing);
    let mut names = Vec::from([spelled]);
    names.extend(alias);
    names
}

/// `/proc/self/exe` of the caller: the program `execve` recorded, or BusyBox
/// for a task the kernel started without one (the shell).
pub(super) fn self_exe() -> String {
    match task::linuxstate::exe() {
        Some(path) => String::from(&*path),
        None => String::from(fhs::bin::BUSYBOX),
    }
}
