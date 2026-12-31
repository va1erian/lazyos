//! The tables against the `wasi` crate (0.11.1, the preview 1 bindings
//! `std` uses, `lib_generated.rs`): every errno, every flag, and the offset
//! of every field the layouts write or read. That crate cannot be linked
//! into a host test (its imports are unresolved off WebAssembly), so its
//! definitions are transcribed in [`w`], field for field, and the compiler
//! lays the structures out: the layouts' hand-written offsets are checked
//! against `repr(C)` on the same field types (no pointer is among them, so
//! the host's layout is wasm32's).

use super::*;
use core::mem::{offset_of, size_of};

/// The `wasi` crate's definitions, transcribed.
#[allow(dead_code, non_upper_case_globals)]
mod w {
    pub struct Errno(u16);
    impl Errno {
        pub const fn raw(&self) -> u16 {
            self.0
        }
        pub const fn name(&self) -> &'static str {
            "errno"
        }
    }
    pub const ERRNO_2BIG: Errno = Errno(1);
    pub const ERRNO_ACCES: Errno = Errno(2);
    pub const ERRNO_AGAIN: Errno = Errno(6);
    pub const ERRNO_BADF: Errno = Errno(8);
    pub const ERRNO_EXIST: Errno = Errno(20);
    pub const ERRNO_FAULT: Errno = Errno(21);
    pub const ERRNO_INTR: Errno = Errno(27);
    pub const ERRNO_INVAL: Errno = Errno(28);
    pub const ERRNO_IO: Errno = Errno(29);
    pub const ERRNO_ISDIR: Errno = Errno(31);
    pub const ERRNO_MFILE: Errno = Errno(33);
    pub const ERRNO_NAMETOOLONG: Errno = Errno(37);
    pub const ERRNO_NOENT: Errno = Errno(44);
    pub const ERRNO_NOMEM: Errno = Errno(48);
    pub const ERRNO_NOSPC: Errno = Errno(51);
    pub const ERRNO_NOSYS: Errno = Errno(52);
    pub const ERRNO_NOTDIR: Errno = Errno(54);
    pub const ERRNO_NOTEMPTY: Errno = Errno(55);
    pub const ERRNO_NOTSUP: Errno = Errno(58);
    pub const ERRNO_OVERFLOW: Errno = Errno(61);
    pub const ERRNO_PERM: Errno = Errno(63);
    pub const ERRNO_PIPE: Errno = Errno(64);
    pub const ERRNO_ROFS: Errno = Errno(69);
    pub const ERRNO_SPIPE: Errno = Errno(70);
    pub const ERRNO_TIMEDOUT: Errno = Errno(73);
    pub const ERRNO_XDEV: Errno = Errno(75);
    pub const ERRNO_NOTCAPABLE: Errno = Errno(76);

    pub struct Raw8(u8);
    impl Raw8 {
        pub const fn raw(&self) -> u8 {
            self.0
        }
    }
    pub struct Raw32(u32);
    impl Raw32 {
        pub const fn raw(&self) -> u32 {
            self.0
        }
    }
    pub const OFLAGS_CREAT: u16 = 1 << 0;
    pub const OFLAGS_DIRECTORY: u16 = 1 << 1;
    pub const OFLAGS_EXCL: u16 = 1 << 2;
    pub const OFLAGS_TRUNC: u16 = 1 << 3;
    pub const FDFLAGS_APPEND: u16 = 1 << 0;
    pub const FDFLAGS_DSYNC: u16 = 1 << 1;
    pub const FDFLAGS_NONBLOCK: u16 = 1 << 2;
    pub const FDFLAGS_RSYNC: u16 = 1 << 3;
    pub const FDFLAGS_SYNC: u16 = 1 << 4;
    pub const LOOKUPFLAGS_SYMLINK_FOLLOW: u32 = 1 << 0;
    pub const WHENCE_SET: Raw8 = Raw8(0);
    pub const WHENCE_CUR: Raw8 = Raw8(1);
    pub const WHENCE_END: Raw8 = Raw8(2);
    pub const CLOCKID_REALTIME: Raw32 = Raw32(0);
    pub const CLOCKID_MONOTONIC: Raw32 = Raw32(1);
    pub const CLOCKID_PROCESS_CPUTIME_ID: Raw32 = Raw32(2);
    pub const CLOCKID_THREAD_CPUTIME_ID: Raw32 = Raw32(3);
    pub const EVENTTYPE_CLOCK: Raw8 = Raw8(0);
    pub const EVENTTYPE_FD_READ: Raw8 = Raw8(1);
    pub const EVENTTYPE_FD_WRITE: Raw8 = Raw8(2);
    pub const SUBCLOCKFLAGS_SUBSCRIPTION_CLOCK_ABSTIME: u16 = 1 << 0;
    pub const PREOPENTYPE_DIR: Raw8 = Raw8(0);
    pub const FILETYPE_CHARACTER_DEVICE: Raw8 = Raw8(2);
    pub const FILETYPE_DIRECTORY: Raw8 = Raw8(3);
    pub const FILETYPE_REGULAR_FILE: Raw8 = Raw8(4);
    pub const FILETYPE_SYMBOLIC_LINK: Raw8 = Raw8(7);
    pub const FILETYPE_SOCKET_STREAM: Raw8 = Raw8(6);
    pub const RIGHTS_SOCK_ACCEPT: u64 = 1 << 29;
    pub const RIGHTS_FD_READ: u64 = 1 << 1;
    pub const RIGHTS_FD_SEEK: u64 = 1 << 2;
    pub const RIGHTS_FD_TELL: u64 = 1 << 5;
    pub const RIGHTS_FD_WRITE: u64 = 1 << 6;

    #[repr(C)]
    pub struct Fdstat {
        pub fs_filetype: u8,
        pub fs_flags: u16,
        pub fs_rights_base: u64,
        pub fs_rights_inheriting: u64,
    }
    #[repr(C)]
    pub struct Filestat {
        pub dev: u64,
        pub ino: u64,
        pub filetype: u8,
        pub nlink: u64,
        pub size: u64,
        pub atim: u64,
        pub mtim: u64,
        pub ctim: u64,
    }
    #[repr(C)]
    pub struct Dirent {
        pub d_next: u64,
        pub d_ino: u64,
        pub d_namlen: u32,
        pub d_type: u8,
    }
    #[repr(C)]
    pub struct PrestatDir {
        pub pr_name_len: u32,
    }
    #[repr(C)]
    pub struct Prestat {
        pub tag: u8,
        pub u: PrestatDir,
    }
    #[repr(C)]
    pub struct EventFdReadwrite {
        pub nbytes: u64,
        pub flags: u16,
    }
    #[repr(C)]
    pub struct Event {
        pub userdata: u64,
        pub error: u16,
        pub type_: u8,
        pub fd_readwrite: EventFdReadwrite,
    }
    #[repr(C)]
    pub struct SubscriptionClock {
        pub id: u32,
        pub timeout: u64,
        pub precision: u64,
        pub flags: u16,
    }
    #[repr(C)]
    pub struct SubscriptionFdReadwrite {
        pub file_descriptor: u32,
    }
    #[repr(C)]
    pub union SubscriptionUU {
        pub clock: core::mem::ManuallyDrop<SubscriptionClock>,
        pub fd_read: core::mem::ManuallyDrop<SubscriptionFdReadwrite>,
    }
    #[repr(C)]
    pub struct SubscriptionU {
        pub tag: u8,
        pub u: SubscriptionUU,
    }
    #[repr(C)]
    pub struct Subscription {
        pub userdata: u64,
        pub u: SubscriptionU,
    }
}

#[test]
fn errnos_are_wasis() {
    let pairs = [
        (errno::TOOBIG, w::ERRNO_2BIG),
        (errno::ACCES, w::ERRNO_ACCES),
        (errno::AGAIN, w::ERRNO_AGAIN),
        (errno::BADF, w::ERRNO_BADF),
        (errno::EXIST, w::ERRNO_EXIST),
        (errno::FAULT, w::ERRNO_FAULT),
        (errno::INTR, w::ERRNO_INTR),
        (errno::INVAL, w::ERRNO_INVAL),
        (errno::IO, w::ERRNO_IO),
        (errno::ISDIR, w::ERRNO_ISDIR),
        (errno::MFILE, w::ERRNO_MFILE),
        (errno::NAMETOOLONG, w::ERRNO_NAMETOOLONG),
        (errno::NOENT, w::ERRNO_NOENT),
        (errno::NOMEM, w::ERRNO_NOMEM),
        (errno::NOSPC, w::ERRNO_NOSPC),
        (errno::NOSYS, w::ERRNO_NOSYS),
        (errno::NOTDIR, w::ERRNO_NOTDIR),
        (errno::NOTEMPTY, w::ERRNO_NOTEMPTY),
        (errno::NOTSUP, w::ERRNO_NOTSUP),
        (errno::PERM, w::ERRNO_PERM),
        (errno::PIPE, w::ERRNO_PIPE),
        (errno::ROFS, w::ERRNO_ROFS),
        (errno::SPIPE, w::ERRNO_SPIPE),
        (errno::XDEV, w::ERRNO_XDEV),
        (errno::NOTCAPABLE, w::ERRNO_NOTCAPABLE),
        (errno::OVERFLOW, w::ERRNO_OVERFLOW),
        (errno::TIMEDOUT, w::ERRNO_TIMEDOUT),
    ];
    for (mine, theirs) in pairs {
        assert_eq!(mine, theirs.raw(), "{}", theirs.name());
    }
    // Every number 0..=76 is one WASI defines, and `from_linux` never
    // answers outside them.
    for linux in 0..200 {
        assert!(errno::from_linux(linux) <= errno::NOTCAPABLE);
    }
}

#[test]
fn linux_errnos_map_by_meaning() {
    assert_eq!(errno::from_linux(2), errno::NOENT);
    assert_eq!(errno::from_linux(13), errno::ACCES);
    assert_eq!(errno::from_linux(22), errno::INVAL);
    assert_eq!(errno::from_linux(38), errno::NOSYS);
    assert_eq!(errno::from_linux(95), errno::NOTSUP);
    // No twin (`ETOOMANYREFS`): `IO`, never the Linux number itself.
    assert_eq!(errno::from_linux(109), errno::IO);
    assert_eq!(errno::linux_result(5), Ok(5));
    assert_eq!(errno::linux_result((-2i64) as u64), Err(errno::NOENT));
    assert_eq!(errno::linux_result((-4095i64) as u64), Err(errno::IO));
    // Values above the error range are values.
    assert_eq!(
        errno::linux_result((-4096i64) as u64),
        Ok((-4096i64) as u64)
    );
}

#[test]
fn flags_are_wasis() {
    assert_eq!(oflags::CREAT, w::OFLAGS_CREAT);
    assert_eq!(oflags::DIRECTORY, w::OFLAGS_DIRECTORY);
    assert_eq!(oflags::EXCL, w::OFLAGS_EXCL);
    assert_eq!(oflags::TRUNC, w::OFLAGS_TRUNC);
    assert_eq!(fdflags::APPEND, w::FDFLAGS_APPEND);
    assert_eq!(fdflags::DSYNC, w::FDFLAGS_DSYNC);
    assert_eq!(fdflags::NONBLOCK, w::FDFLAGS_NONBLOCK);
    assert_eq!(fdflags::RSYNC, w::FDFLAGS_RSYNC);
    assert_eq!(fdflags::SYNC, w::FDFLAGS_SYNC);
    assert_eq!(lookupflags::SYMLINK_FOLLOW, w::LOOKUPFLAGS_SYMLINK_FOLLOW);
    assert_eq!(whence::SET, w::WHENCE_SET.raw());
    assert_eq!(whence::CUR, w::WHENCE_CUR.raw());
    assert_eq!(whence::END, w::WHENCE_END.raw());
    assert_eq!(clock::REALTIME, w::CLOCKID_REALTIME.raw());
    assert_eq!(clock::MONOTONIC, w::CLOCKID_MONOTONIC.raw());
    assert_eq!(clock::PROCESS_CPUTIME, w::CLOCKID_PROCESS_CPUTIME_ID.raw());
    assert_eq!(clock::THREAD_CPUTIME, w::CLOCKID_THREAD_CPUTIME_ID.raw());
    assert_eq!(eventtype::CLOCK, w::EVENTTYPE_CLOCK.raw());
    assert_eq!(eventtype::FD_READ, w::EVENTTYPE_FD_READ.raw());
    assert_eq!(eventtype::FD_WRITE, w::EVENTTYPE_FD_WRITE.raw());
    assert_eq!(
        subclockflags::ABSTIME,
        w::SUBCLOCKFLAGS_SUBSCRIPTION_CLOCK_ABSTIME
    );
    assert_eq!(PREOPENTYPE_DIR, w::PREOPENTYPE_DIR.raw());
    assert_eq!(filetype::DIRECTORY, w::FILETYPE_DIRECTORY.raw());
    assert_eq!(filetype::REGULAR_FILE, w::FILETYPE_REGULAR_FILE.raw());
    assert_eq!(filetype::SYMBOLIC_LINK, w::FILETYPE_SYMBOLIC_LINK.raw());
    assert_eq!(
        filetype::CHARACTER_DEVICE,
        w::FILETYPE_CHARACTER_DEVICE.raw()
    );
    assert_eq!(filetype::SOCKET_STREAM, w::FILETYPE_SOCKET_STREAM.raw());
    assert_eq!(RIGHTS_ALL, (w::RIGHTS_SOCK_ACCEPT << 1) - 1);
    assert_eq!(rights::FD_READ, w::RIGHTS_FD_READ);
    assert_eq!(rights::FD_SEEK, w::RIGHTS_FD_SEEK);
    assert_eq!(rights::FD_TELL, w::RIGHTS_FD_TELL);
    assert_eq!(rights::FD_WRITE, w::RIGHTS_FD_WRITE);
}

#[test]
fn fdstat_layout() {
    assert_eq!(size_of::<w::Fdstat>(), layout::FDSTAT_BYTES);
    let bytes = layout::fdstat(4, 0x11, 0x0102_0304_0506_0708, 9);
    assert_eq!(bytes[offset_of!(w::Fdstat, fs_filetype)], 4);
    let at = offset_of!(w::Fdstat, fs_flags);
    assert_eq!(u16::from_le_bytes([bytes[at], bytes[at + 1]]), 0x11);
    let at = offset_of!(w::Fdstat, fs_rights_base);
    assert_eq!(bytes[at..at + 8], 0x0102_0304_0506_0708u64.to_le_bytes());
    let at = offset_of!(w::Fdstat, fs_rights_inheriting);
    assert_eq!(bytes[at..at + 8], 9u64.to_le_bytes());
}

#[test]
fn filestat_layout() {
    assert_eq!(size_of::<w::Filestat>(), layout::FILESTAT_BYTES);
    let stat = layout::Filestat {
        dev: 1,
        ino: 2,
        filetype: 3,
        nlink: 4,
        size: 5,
        atim: 6,
        mtim: 7,
        ctim: 8,
    };
    let bytes = stat.to_bytes();
    let word = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
    assert_eq!(word(offset_of!(w::Filestat, dev)), 1);
    assert_eq!(word(offset_of!(w::Filestat, ino)), 2);
    assert_eq!(bytes[offset_of!(w::Filestat, filetype)], 3);
    assert_eq!(word(offset_of!(w::Filestat, nlink)), 4);
    assert_eq!(word(offset_of!(w::Filestat, size)), 5);
    assert_eq!(word(offset_of!(w::Filestat, atim)), 6);
    assert_eq!(word(offset_of!(w::Filestat, mtim)), 7);
    assert_eq!(word(offset_of!(w::Filestat, ctim)), 8);
}

#[test]
fn dirent_prestat_event_layouts() {
    assert_eq!(size_of::<w::Dirent>(), layout::DIRENT_BYTES);
    let bytes = layout::dirent(7, 8, 9, 4);
    let at = offset_of!(w::Dirent, d_next);
    assert_eq!(bytes[at..at + 8], 7u64.to_le_bytes());
    let at = offset_of!(w::Dirent, d_ino);
    assert_eq!(bytes[at..at + 8], 8u64.to_le_bytes());
    let at = offset_of!(w::Dirent, d_namlen);
    assert_eq!(bytes[at..at + 4], 9u32.to_le_bytes());
    assert_eq!(bytes[offset_of!(w::Dirent, d_type)], 4);

    assert_eq!(size_of::<w::Prestat>(), layout::PRESTAT_BYTES);
    let bytes = layout::prestat_dir(5);
    assert_eq!(bytes[offset_of!(w::Prestat, tag)], 0);
    let at = offset_of!(w::Prestat, u);
    assert_eq!(bytes[at..at + 4], 5u32.to_le_bytes());

    assert_eq!(size_of::<w::Event>(), layout::EVENT_BYTES);
    let bytes = layout::event(0xabcd, 27, 1, 99);
    let at = offset_of!(w::Event, userdata);
    assert_eq!(bytes[at..at + 8], 0xabcdu64.to_le_bytes());
    let at = offset_of!(w::Event, error);
    assert_eq!(bytes[at..at + 2], 27u16.to_le_bytes());
    assert_eq!(bytes[offset_of!(w::Event, type_)], 1);
    let at = offset_of!(w::Event, fd_readwrite) + offset_of!(w::EventFdReadwrite, nbytes);
    assert_eq!(bytes[at..at + 8], 99u64.to_le_bytes());
    let bytes = layout::hangup(bytes);
    let at = offset_of!(w::Event, fd_readwrite) + offset_of!(w::EventFdReadwrite, flags);
    assert_eq!(bytes[at..at + 2], layout::EVENTRWFLAGS_HANGUP.to_le_bytes());
}

#[test]
fn subscription_layout() {
    assert_eq!(size_of::<w::Subscription>(), layout::SUBSCRIPTION_BYTES);
    let union_at = offset_of!(w::Subscription, u) + offset_of!(w::SubscriptionU, u);
    let tag_at = offset_of!(w::Subscription, u) + offset_of!(w::SubscriptionU, tag);
    let mut bytes = [0u8; layout::SUBSCRIPTION_BYTES];
    bytes[..8].copy_from_slice(&42u64.to_le_bytes());
    bytes[tag_at] = eventtype::CLOCK;
    let at = union_at + offset_of!(w::SubscriptionClock, id);
    bytes[at..at + 4].copy_from_slice(&1u32.to_le_bytes());
    let at = union_at + offset_of!(w::SubscriptionClock, timeout);
    bytes[at..at + 8].copy_from_slice(&5_000u64.to_le_bytes());
    let at = union_at + offset_of!(w::SubscriptionClock, flags);
    bytes[at..at + 2].copy_from_slice(&1u16.to_le_bytes());
    let clock = layout::Subscribe::Clock {
        id: 1,
        timeout: 5_000,
        abstime: true,
    };
    assert_eq!(layout::subscription(&bytes), Some((42, clock)));
    bytes[tag_at] = eventtype::FD_READ;
    let at = union_at + offset_of!(w::SubscriptionFdReadwrite, file_descriptor);
    bytes[at..at + 4].copy_from_slice(&3u32.to_le_bytes());
    assert_eq!(
        layout::subscription(&bytes),
        Some((42, layout::Subscribe::Read(3)))
    );
    bytes[tag_at] = 3;
    assert_eq!(layout::subscription(&bytes), None);
}

#[test]
fn the_table_names_each_import_once() {
    for (index, func) in FUNCS.iter().enumerate() {
        assert_eq!(
            find(func.module.as_bytes(), func.name.as_bytes()),
            Some(index)
        );
        assert!(func.params.len() <= 9, "{}", func.name);
    }
    assert_eq!(FUNCS[nr::PATH_OPEN as usize].name, "path_open");
    assert_eq!(FUNCS[nr::PROC_EXIT as usize].name, "proc_exit");
    assert!(!FUNCS[nr::PROC_EXIT as usize].returns);
    assert_eq!(FUNCS[nr::SOCK_SHUTDOWN as usize].name, "sock_shutdown");
    assert_eq!(FUNCS[nr::THREAD_SPAWN as usize].name, "thread-spawn");
    assert_eq!(find(b"wasi_snapshot_preview1", b"no_such"), None);
    assert_eq!(find(b"lazyos", b"fd_write"), None);
}
