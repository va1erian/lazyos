//! The fabricated `/proc`: its directories, and the mount tables
//! `/proc/mounts` (also reached as `/proc/self/mounts`) and
//! `/proc/self/mountinfo`. Tools such as BusyBox `df` and `mount` find out
//! what is mounted by reading them.
//!
//! There is no procfs mount: like the other fabricated entries of
//! [`super::path`] these are answered by name, and their bytes are rebuilt
//! from the ABI mount table each time they are opened (or stat'ed), so they
//! always match what [`crate::fs::abi_mounts`] holds. They are read-only.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::fs::vfs::{self, FileKind, Meta};

/// Inode numbers of the fabricated files (distinct from the synthetic
/// directories' 1).
const MOUNTS_INO: u64 = 2;
const MOUNTINFO_INO: u64 = 3;
/// First inode number of the [`super::procinfo`] files.
const INFO_INO: u64 = 10;

/// Which fabricated file a path names.
#[derive(Clone, Copy)]
enum Kind {
    Mounts,
    MountInfo,
}

impl Kind {
    fn at(path: &str) -> Option<Kind> {
        match &*super::procpid::as_self(path) {
            "/proc/mounts" | "/proc/self/mounts" => Some(Kind::Mounts),
            "/proc/self/mountinfo" => Some(Kind::MountInfo),
            _ => None,
        }
    }

    fn ino(self) -> u64 {
        match self {
            Kind::Mounts => MOUNTS_INO,
            Kind::MountInfo => MOUNTINFO_INO,
        }
    }
}

/// One row of the mount table, as a `/proc` reader wants to see it.
struct Mount {
    point: String,
    fs_type: &'static str,
    read_only: bool,
    /// Extra option words from the mount flags (`,noexec,nosuid`).
    options: String,
}

impl Mount {
    /// Describe a mount from the VFS's `(mount point, filesystem name)` pair.
    ///
    /// The name is the diagnostic one filesystems already publish
    /// (`"ext2 (rw)"`, `"fat16 (ro)"`, `"ramfs"`, `"overlay (abi rw)"`): its
    /// first word is the type and a `(ro)` marks a mount that cannot be
    /// written. The type is reported under the name Linux tools know it by.
    fn from_vfs(point: String, name: &'static str, flags: vfs::MountFlags) -> Mount {
        let fs_type = match name.split(' ').next().unwrap_or(name) {
            "fat16" => "vfat",
            other => other,
        };
        Mount {
            point,
            fs_type,
            read_only: name.contains("(ro)") || flags.ro,
            options: flags.proc_suffix(),
        }
    }

    /// The `ro`/`rw` mount option.
    fn access(&self) -> &'static str {
        if self.read_only {
            "ro"
        } else {
            "rw"
        }
    }
}

fn mount_table() -> Vec<Mount> {
    crate::fs::abi_mounts()
        .into_iter()
        .map(|(point, name)| {
            let flags = crate::fs::abi_mount_flags(&point);
            Mount::from_vfs(point, name, flags)
        })
        .collect()
}

/// Escape a field the way the kernel does, so a space in a path cannot be
/// mistaken for a column break: space, tab, newline and backslash become
/// three-digit octal escapes.
fn escape(field: &str) -> String {
    let mut out = String::with_capacity(field.len());
    for ch in field.chars() {
        match ch {
            ' ' | '\t' | '\n' | '\\' => out.push_str(&format!("\\{:03o}", ch as u32)),
            _ => out.push(ch),
        }
    }
    out
}

/// `/proc/mounts`: `source mount-point type options dump pass`. There is no
/// block-device node to name, so the source repeats the type, as it does for
/// Linux's own pseudo filesystems.
fn render_mounts(table: &[Mount]) -> String {
    let mut out = String::new();
    for mount in table {
        out.push_str(&format!(
            "{} {} {} {}{} 0 0\n",
            mount.fs_type,
            escape(&mount.point),
            mount.fs_type,
            mount.access(),
            mount.options
        ));
    }
    out
}

/// `/proc/self/mountinfo`: `id parent major:minor root point options - type
/// source super-options`. Every mount is a top-level one (parent: the root),
/// with an anonymous `0:N` device number.
fn render_mountinfo(table: &[Mount]) -> String {
    let mut out = String::new();
    for (index, mount) in table.iter().enumerate() {
        let id = index + 1;
        let parent = if index == 0 { id } else { 1 };
        out.push_str(&format!(
            "{id} {parent} 0:{id} / {} {access}{extra} - {ty} {ty} {access}\n",
            escape(&mount.point),
            access = mount.access(),
            extra = mount.options,
            ty = mount.fs_type,
        ));
    }
    out
}

/// The bytes of the fabricated file at `path`, if it is one: a mount table
/// here, a machine file ([`super::procinfo`]), a process's
/// ([`super::procpid`]) or an `/etc` file ([`super::etcfs`]).
pub(super) fn contents(path: &str) -> Option<Vec<u8>> {
    let Some(kind) = Kind::at(path) else {
        return super::procinfo::contents(path)
            .or_else(|| super::procpid::contents(path))
            .or_else(|| super::etcfs::contents(path));
    };
    let table = mount_table();
    let text = match kind {
        Kind::Mounts => render_mounts(&table),
        Kind::MountInfo => render_mountinfo(&table),
    };
    Some(text.into_bytes())
}

/// Metadata for the fabricated entry at `path`: a world-readable regular file
/// as long as its current contents, or a process's directory.
pub(super) fn meta(path: &str) -> Option<Meta> {
    if let Some(meta) = super::etcfs::meta(path) {
        return Some(meta);
    }
    let Some(kind) = Kind::at(path) else {
        let Some(index) = super::procinfo::files().position(|file| file == path) else {
            return super::procpid::meta(path);
        };
        let size = super::procinfo::contents(path)?.len() as u64;
        return Some(file_meta(INFO_INO + index as u64, size));
    };
    let size = contents(path)?.len() as u64;
    Some(file_meta(kind.ino(), size))
}

/// A world-readable regular file of `size` bytes.
fn file_meta(ino: u64, size: u64) -> Meta {
    Meta {
        ino,
        mode: vfs::S_IFREG | 0o444,
        uid: 0,
        gid: 0,
        size,
        kind: FileKind::File,
        // Generated on open, so there is no time to report.
        times: vfs::Times::default(),
        nlink: 1,
    }
}

/// What a synthetic directory lists: `(name, is_directory)`, or `None` for a
/// directory that is not one of these.
pub(super) fn children(dir: &str) -> Option<Vec<(String, bool)>> {
    let files = |prefix: &str, names: &mut Vec<(String, bool)>| {
        for path in super::procinfo::files().chain([
            "/proc/mounts",
            "/proc/self/mounts",
            "/proc/self/mountinfo",
        ]) {
            if let Some(name) = path.strip_prefix(prefix) {
                if !name.contains('/') {
                    names.push((String::from(name), false));
                }
            }
        }
    };
    let mut names = Vec::new();
    match dir {
        "/etc" => names.extend(super::etcfs::names()),
        "/proc" => {
            names.extend(super::procpid::pids().into_iter().map(|pid| (pid, true)));
            for dir in ["self", "sys", "sysvipc", "thread-self"] {
                names.push((String::from(dir), true));
            }
            files("/proc/", &mut names);
        }
        "/dev" => {
            let nodes = super::path::DEVICES.iter().chain(super::path::TERMINALS);
            names.extend(
                nodes.filter_map(|node| Some((String::from(node.strip_prefix("/dev/")?), false))),
            );
            names.extend(["pts", "shm"].map(|name| (String::from(name), true)));
        }
        "/dev/pts" => {
            let open = crate::tty::pty::Pty::slaves();
            names.extend(open.into_iter().map(|index| (format!("{index}"), false)));
        }
        _ if super::procpid::as_self(dir) == "/proc/self" => {
            names.extend(super::procpid::children(dir)?);
            files("/proc/self/", &mut names);
        }
        "/proc/sys" => names.extend(["fs", "kernel"].map(|name| (String::from(name), true))),
        "/proc/sys/fs" => names.push((String::from("inotify"), true)),
        "/proc/sys/fs/inotify" => files("/proc/sys/fs/inotify/", &mut names),
        "/proc/sys/kernel" => files("/proc/sys/kernel/", &mut names),
        "/proc/sysvipc" => files("/proc/sysvipc/", &mut names),
        _ => return super::procpid::children(dir).or_else(|| super::etcmap::children(dir)),
    }
    Some(names)
}
