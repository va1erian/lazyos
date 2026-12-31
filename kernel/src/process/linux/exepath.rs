//! Which file a program's path means once it runs: what `/proc/self/exe`
//! names. Split from [`super::path`] to keep that file under the size limit.

use alloc::format;
use alloc::string::String;

use crate::fs::vfs::Id;
use crate::task;

use super::path::system_bin_path;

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

/// `/proc/self/exe` of the caller: the program `execve` recorded, or BusyBox
/// for a task the kernel started without one (the shell).
pub(super) fn self_exe() -> String {
    match task::linuxstate::exe() {
        Some(path) => String::from(&*path),
        None => String::from(fhs::bin::BUSYBOX),
    }
}
