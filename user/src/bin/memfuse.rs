//! `memfuse` (`/system/bin/memfuse`): an in-memory filesystem served from
//! user space at `/mnt/<name>` (docs/smb-plan.md stage F1). It proves the
//! FUSE mechanism with no network: every `ls`, `cat`, `cp` or `echo >` under
//! the mount is a request the kernel hands this task (syscall 35) and this
//! task answers from `fused::memfs`.
//!
//! Usage: `memfuse [-r] [-s MiB] [-n MS] [name]` (default `mem`, 32 MiB). `-r`
//! mounts read-only. `-n` naps at least `MS` milliseconds before every answer,
//! a slow stick or a far server: what such a daemon holds up is measurable
//! with a fast one. Needs `CAP_FS_PROVIDER` (root has it). It runs until it is
//! killed; the kernel then fails the mount's calls and unmounts it. Prints
//! `MEMFUSE:UP /mnt/<name>` once mounted, `MEMFUSE:FAIL <reason>` otherwise.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use core::panic::PanicInfo;
use user::trace;

use fused::daemon::{serve_one, Buffers, Provider};
use fused::memfs::MemFs;
use fused::wire::FLAG_RO;
use fused::wire::{Reply, Request};
use user::sys;

const DEFAULT_NAME: &str = "mem";
const DEFAULT_MIB: usize = 32;
const MAX_MIB: usize = 512;
const MAX_NODES: usize = 4096;

struct Options {
    name: String,
    flags: u64,
    capacity: usize,
    /// Ticks (10 ms) to nap before each answer.
    nap_ticks: u64,
}

fn usage() -> String {
    String::from("usage: memfuse [-r] [-s MiB] [-n MS] [name]")
}

fn parse() -> Result<Options, String> {
    let mut opts = Options {
        name: String::from(DEFAULT_NAME),
        flags: 0,
        capacity: DEFAULT_MIB << 20,
        nap_ticks: 0,
    };
    let mut args = sys::args().skip(1);
    while let Some(arg) = args.next() {
        match arg {
            "-r" => opts.flags |= FLAG_RO,
            "-s" => {
                let mib = args.next().and_then(|v| v.parse::<usize>().ok());
                opts.capacity = mib
                    .filter(|m| (1..=MAX_MIB).contains(m))
                    .ok_or_else(usage)?
                    << 20;
            }
            "-n" => {
                let ms = args.next().and_then(|v| v.parse::<u64>().ok());
                opts.nap_ticks = ms.ok_or_else(usage)?.div_ceil(10);
            }
            name if !name.starts_with('-') => opts.name = String::from(name),
            _ => return Err(usage()),
        }
    }
    Ok(opts)
}

/// The filesystem clock: wall-clock seconds.
fn now() -> i64 {
    (sys::wall_centis() / 100) as i64
}

fn run() -> Result<(), String> {
    let opts = parse()?;
    let cred = sys::cred_get(None).map_err(|e| format!("credentials: errno {e}"))?;
    let mut fs = MemFs::new(opts.capacity, MAX_NODES, cred.uid, cred.gid, now);
    let mut mount = sys::fuse::Mount::register(&opts.name, opts.flags)
        .map_err(|e| format!("mount /mnt/{}: errno {e}", opts.name))?;
    trace::line!(trace::Channel::Memfuse, "UP /mnt/{}", opts.name);
    let mut buffers = Buffers::new();
    let mut provider = Napping {
        mount: &mut mount,
        ticks: opts.nap_ticks,
    };
    loop {
        serve_one(&mut fs, &mut provider, &mut buffers).map_err(|e| format!("serve: errno {e}"))?;
    }
}

/// The mount, answering each request only after `ticks` (`-n`).
struct Napping<'a> {
    mount: &'a mut sys::fuse::Mount,
    ticks: u64,
}

impl Provider for Napping<'_> {
    fn next(&mut self, payload: &mut [u8]) -> Result<Option<Request>, i64> {
        self.mount.next(payload)
    }

    fn reply(&mut self, reply: &Reply, data: &[u8]) -> Result<(), i64> {
        // One more tick covers a partly elapsed current one.
        let until = sys::clock()
            .saturating_add(self.ticks)
            .saturating_add(u64::from(self.ticks > 0));
        while sys::clock() < until {
            let _ = sys::wait(sys::clock() + 1);
        }
        self.mount.reply(reply, data)
    }
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    match run() {
        Ok(()) => sys::exit(0),
        Err(message) => {
            trace::line!(trace::Channel::Memfuse, "FAIL {message}");
            sys::exit(1)
        }
    }
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    trace::line!(trace::Channel::Memfuse, "FAIL panic");
    sys::exit(1)
}
