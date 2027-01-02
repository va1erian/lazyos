//! The fabricated `/proc` files that describe the machine, beside the mount
//! tables of [`super::procfs`] and the processes of [`super::procpid`]:
//!
//! * `/proc/cpuinfo` (one processor, the CPU's backend: `abi::cpuinfo`),
//!   `/proc/meminfo` (the frame
//!   allocator's totals), `/proc/uptime`, `/proc/loadavg`, `/proc/stat` (one
//!   `cpu` line from the scheduler's idle accounting), `/proc/version`,
//!   `/proc/filesystems`;
//! * `/proc/cmdline` and `/proc/sys/kernel/*`, the answers of
//!   `os.lazy.process.v1` (`System`) one to a file, and the limits of `inotify`
//!   in `/proc/sys/fs/inotify`. They are for reading: none of these can be set;
//! * those of System V IPC and its lists in `/proc/sysvipc` ([`super::sysv`]).
//!
//! Every value is real; fields the kernel does not track are reported as zero.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::{OS_TYPE, RELEASE};
use crate::fs::watch;
use crate::ipc::kernel_services::process::system;
use crate::task;

/// Every path this module answers.
pub(super) fn files() -> impl Iterator<Item = &'static str> {
    FILES.iter().chain(super::sysv::FILES).copied()
}

/// Those it answers itself.
const FILES: &[&str] = &[
    "/proc/cpuinfo",
    "/proc/meminfo",
    "/proc/uptime",
    "/proc/loadavg",
    "/proc/stat",
    "/proc/version",
    "/proc/filesystems",
    "/proc/cmdline",
    "/proc/sys/fs/inotify/max_queued_events",
    "/proc/sys/fs/inotify/max_user_instances",
    "/proc/sys/fs/inotify/max_user_watches",
    "/proc/sys/kernel/hostname",
    "/proc/sys/kernel/osrelease",
    "/proc/sys/kernel/ostype",
    "/proc/sys/kernel/pid_max",
    "/proc/sys/kernel/tainted",
    "/proc/sys/kernel/threads-max",
];

/// The directories they are in, below `/proc`.
pub(super) const DIRS: &[&str] = &[
    "/proc/sys",
    "/proc/sys/fs",
    "/proc/sys/fs/inotify",
    "/proc/sys/kernel",
    "/proc/sysvipc",
];

fn meminfo() -> String {
    let stats = crate::mem::frame_stats();
    let kib = |frames: usize| frames as u64 * 4;
    format!(
        "MemTotal:       {:>8} kB\nMemFree:        {:>8} kB\nMemAvailable:   {:>8} kB\n\
         Buffers:               0 kB\nCached:                0 kB\nSwapTotal:             0 kB\n\
         SwapFree:              0 kB\n",
        kib(stats.total),
        kib(stats.free),
        kib(stats.free)
    )
}

/// Seconds since boot as `s.cc`, the shape `/proc/uptime` uses.
fn seconds(ticks: u64) -> String {
    format!("{}.{:02}", ticks / 100, ticks % 100)
}

fn uptime() -> String {
    format!(
        "{} {}\n",
        seconds(task::ticks()),
        seconds(task::idle_ticks())
    )
}

fn loadavg() -> String {
    let tasks = (1..task::MAX_TASKS)
        .filter(|&slot| task::aspace_of(slot).is_some())
        .count();
    format!("0.00 0.00 0.00 1/{tasks} {}\n", task::current())
}

/// `/proc/stat`: the busy/idle split the scheduler measures, in 100 Hz ticks
/// (Linux's `USER_HZ`).
fn stat() -> String {
    let (all, idle) = (task::ticks(), task::idle_ticks());
    let busy = all.saturating_sub(idle);
    let line = format!("{busy} 0 0 {idle} 0 0 0 0 0 0");
    format!("cpu  {line}\ncpu0 {line}\nbtime 0\nprocesses 0\n")
}

/// `/proc/version`: the Linux-shaped line, then ` image <id>` when the boot
/// config named the build (`LAZYOS_NETBOOT=1`, `crate::fs::boot_image`), which
/// Settings -> About reads.
fn version() -> String {
    let image = crate::fs::boot_image::get().map_or_else(String::new, |id| format!(" image {id}"));
    let machine = super::abi::MACHINE;
    format!("{OS_TYPE} version {RELEASE} ({machine}) Linux-compatible ABI{image}\n")
}

fn filesystems() -> String {
    String::from("nodev\tramfs\nnodev\tproc\n\text2\n\tvfat\n")
}

/// A file of one line.
fn line(value: impl core::fmt::Display) -> String {
    format!("{value}\n")
}

/// The bytes of the fabricated file at `path`, if this module answers it.
pub(super) fn contents(path: &str) -> Option<Vec<u8>> {
    let text = match path {
        "/proc/cpuinfo" => super::abi::cpuinfo(),
        "/proc/meminfo" => meminfo(),
        "/proc/uptime" => uptime(),
        "/proc/loadavg" => loadavg(),
        "/proc/stat" => stat(),
        "/proc/version" => version(),
        "/proc/filesystems" => filesystems(),
        "/proc/cmdline" => line(system().command_line),
        "/proc/sys/fs/inotify/max_queued_events" => line(watch::EVENTS_MAX),
        "/proc/sys/fs/inotify/max_user_instances" => line(watch::INSTANCES_MAX),
        "/proc/sys/fs/inotify/max_user_watches" => line(watch::WATCHES_MAX),
        "/proc/sys/kernel/hostname" => line(system().host_name),
        "/proc/sys/kernel/osrelease" => line(system().release),
        "/proc/sys/kernel/ostype" => line(system().os_type),
        "/proc/sys/kernel/pid_max" => line(system().pid_max),
        "/proc/sys/kernel/tainted" => line(system().tainted),
        "/proc/sys/kernel/threads-max" => line(system().threads_max),
        _ => super::sysv::contents(path)?,
    };
    Some(text.into_bytes())
}
