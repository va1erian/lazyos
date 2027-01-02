//! `copy_file_range`, `sendfile` of files and `CopyRange` of
//! `os.lazy.vfs.v1` (`fs::copy`): what goes, which positions move, what is
//! refused, and a soak against a model.

mod sending;

use super::filemap::sys6;
use super::*;
use crate::tests::vfs_client::{code, with_services};

pub(in crate::tests) const CASES: &[(&str, Test)] = &[
    ("linux_copy_file_range", ranges),
    ("linux_copy_file_range_refusals", refusals),
    ("linux_copy_file_range_onto_itself", itself),
    ("linux_sendfile_of_files", sending::sendfile_files),
    ("linux_sendfile_to_a_full_pipe", sending::full_pipe),
    ("linux_sendfile_to_whole_messages", sending::whole_messages),
    ("linux_sendfile_of_a_stream", sending::of_a_stream),
    ("linux_copy_names_on_fat", names_on_fat),
    ("linux_vfs_service_copy_range", service),
    ("linux_copy_file_range_soak", soak),
];

const SYS_PIPE2: u64 = 293;
const SYS_SENDFILE: u64 = 40;
const SYS_MEMFD_CREATE: u64 = 319;
const SYS_COPY_FILE_RANGE: u64 = 326;
const NONBLOCK: u64 = 0x800;
const EAGAIN: u64 = 11;
const EOVERFLOW: u64 = 75;

const fn no(errno: u64) -> i64 {
    -(errno as i64)
}

const BASES: [&str; 2] = ["/data", "/tmp"];
/// From one filesystem to the other: neither volume holds a file of more than
/// one piece twice.
const ACROSS: [(&str, &str); 2] = [("/data", "/tmp"), ("/tmp", "/data")];

fn copy(from: (u64, Option<&mut u64>), to: (u64, Option<&mut u64>), len: u64) -> i64 {
    let at = |offset: Option<&mut u64>| offset.map_or(0, |offset| offset as *mut u64 as u64);
    raw([from.0, at(from.1), to.0, at(to.1), len, 0])
}

fn raw(args: [u64; 6]) -> i64 {
    process::linux::dispatch_args6_for_test(SYS_COPY_FILE_RANGE, args) as i64
}

fn sendfile(out: u64, input: u64, offset: Option<&mut u64>, count: u64) -> i64 {
    let at = offset.map_or(0, |offset| offset as *mut u64 as u64);
    syscall(SYS_SENDFILE, out, input, at, count) as i64
}

fn position(fd: u64) -> u64 {
    syscall(SYS_LSEEK, fd, 0, 1, 0)
}

fn chmod(path: &str, mode: u64) -> Result<(), String> {
    let got = path_call(90, path, mode);
    check!(got == 0, "chmod({path}) gave {got:#x}");
    Ok(())
}

fn unlink(path: &str) -> Result<(), String> {
    let got = path_call(SYS_UNLINK, path, 0);
    check!(got == 0, "unlink({path}) gave {got:#x}");
    Ok(())
}

fn seek(fd: u64, to: u64) {
    syscall(SYS_LSEEK, fd, to, 0, 0);
}

fn opened(path: &str, flags: u64) -> Result<u64, String> {
    let fd = open(path, flags);
    check!(fd < 64, "open({path}) gave {fd:#x}");
    Ok(fd)
}

/// By the descriptors' positions and by given ones, short at the end, past it
/// into a hole, more than one piece, and between a file and a memfd.
fn ranges() -> Result<(), String> {
    let data = Data::new(0)?;
    for (base, other) in ACROSS {
        let (one, two) = (format!("{base}/one"), format!("{other}/two"));
        let bytes = pattern_bytes(3, 300_000);
        put(&one, &bytes)?;
        put(&two, b"0123456789")?;
        let (input, output) = (opened(&one, O_RDONLY)?, opened(&two, O_RDWR)?);
        seek(input, 5);
        seek(output, 2);
        check!(copy((input, None), (output, None), 4) == 4, "{base}: four");
        check!((position(input), position(output)) == (9, 6), "positions");
        let mut want = b"01".to_vec();
        want.extend_from_slice(&bytes[5..9]);
        want.extend_from_slice(b"6789");
        check!(slurp(&two)? == want, "{base}: four bytes");

        let (mut from, mut to) = (299_990, 20);
        let went = copy((input, Some(&mut from)), (output, Some(&mut to)), 100);
        check!(
            went == 10 && (from, to) == (300_000, 30),
            "{went} {from} {to}"
        );
        check!((position(input), position(output)) == (9, 6), "positions");
        want.resize(20, 0);
        want.extend_from_slice(&bytes[299_990..]);
        check!(slurp(&two)? == want, "{base}: after a hole");
        let went = copy((input, Some(&mut from)), (output, None), 100);
        check!(went == 0 && position(output) == 6, "at the end: {went}");

        let (mut from, mut to) = (0, 0);
        let all = copy((input, Some(&mut from)), (output, Some(&mut to)), 1 << 40);
        check!(all == 300_000, "{base}: all of it: {all}");
        check!(slurp(&two)? == bytes, "{base}: all of it");

        let name = c"copy".as_ptr() as u64;
        let mem = syscall(SYS_MEMFD_CREATE, name, 0, 0, 0);
        check!(mem < 64, "memfd_create: {mem:#x}");
        let mut from = 100;
        let went = copy((input, Some(&mut from)), (mem, None), 1000);
        check!(went == 1000 && position(mem) == 1000, "to a memfd: {went}");
        check!(syscall(SYS_FTRUNCATE, output, 0, 0, 0) == 0, "ftruncate");
        let mut from = 1;
        let mut to = 0;
        let went = copy((mem, Some(&mut from)), (output, Some(&mut to)), 5000);
        check!(went == 999, "from a memfd: {went}");
        check!(slurp(&two)? == bytes[101..1100], "{base}: by a memfd");
        for fd in [input, output, mem] {
            close(fd);
        }
        unlink(&one)?;
        unlink(&two)?;
    }
    data.check_clean()
}

fn refusals() -> Result<(), String> {
    let data = Data::new(0)?;
    for base in BASES {
        let (one, two) = (format!("{base}/one"), format!("{base}/two"));
        put(&one, b"some bytes")?;
        put(&two, b"")?;
        let (input, output) = (opened(&one, O_RDONLY)?, opened(&two, O_WRONLY)?);
        let more = opened(&two, O_WRONLY | O_APPEND)?;
        let dir = opened(base, O_RDONLY)?;
        let null = opened("/dev/null", O_RDWR)?;
        let mut pipe = [0i32; 2];
        let ends = pipe.as_mut_ptr() as u64;
        check!(syscall(SYS_PIPE2, ends, 0, 0, 0) == 0, "pipe2");
        let by = |from: u64, to: u64| copy((from, None), (to, None), 4);
        for (what, got, errno) in [
            ("no source", by(63, output), EBADF),
            ("no target", by(input, 63), EBADF),
            ("a source for writing", by(output, output), EBADF),
            ("a target for reading", by(input, input), EBADF),
            ("appending", by(input, more), EBADF),
            ("a directory", by(input, dir), EISDIR),
            ("from a directory", by(dir, output), EISDIR),
            ("a device", by(input, null), EINVAL),
            ("a pipe", by(input, pipe[1] as u64), EINVAL),
            ("from a pipe", by(pipe[0] as u64, output), EINVAL),
            ("a flag", raw([input, 0, output, 0, 4, 1]), EINVAL),
            ("sendfile to no file", sendfile(63, input, None, 1), EBADF),
            (
                "sendfile to a reader",
                sendfile(input, input, None, 1),
                EBADF,
            ),
            (
                "sendfile of a writer",
                sendfile(output, output, None, 1),
                EBADF,
            ),
            (
                "sendfile, appending",
                sendfile(more, input, None, 1),
                EINVAL,
            ),
            (
                "sendfile of a directory",
                sendfile(output, dir, None, 1),
                EINVAL,
            ),
        ] {
            check!(got == no(errno), "{base}: {what} gave {got}");
        }
        let at = |from: u64, to: u64, len: u64| {
            let (mut from, mut to) = (from, to);
            copy((input, Some(&mut from)), (output, Some(&mut to)), len)
        };
        check!(at(1 << 63, 0, 1) == no(EINVAL), "a negative start");
        check!(at(0, u64::MAX, 1) == no(EINVAL), "a negative target");
        check!(at(1, 0, u64::MAX) == no(EOVERFLOW), "around the end");
        check!(at(0, i64::MAX as u64, 1) == no(EFBIG), "past the largest");
        check!(at(0, 0, 0) == 0, "nothing");
        let trusted = crate::user_ptr::set_trust_kernel_pointers(false);
        let bad = [
            raw([input, 8, output, 0, 1, 0]),
            raw([input, 0, output, 8, 1, 0]),
            syscall(SYS_SENDFILE, output, input, 8, 1) as i64,
        ];
        crate::user_ptr::set_trust_kernel_pointers(trusted);
        check!(bad == [no(EFAULT); 3], "bad offsets gave {bad:?}");
        check!(slurp(&two)?.is_empty(), "a refused copy wrote");
        check!(position(input) == 0, "a refused copy moved the source");
        read_only_offset(input, output)?;
        check!(slurp(&two)? == b"some", "the copy that could not say so");
        check!(syscall(SYS_FTRUNCATE, output, 0, 0, 0) == 0, "ftruncate");
        for fd in [
            input,
            output,
            more,
            dir,
            null,
            pipe[0] as u64,
            pipe[1] as u64,
        ] {
            close(fd);
        }
    }
    data.check_clean()
}

/// The source's next offset cannot be stored: an error, but the target moves
/// on past what was written.
fn read_only_offset(input: u64, output: u64) -> Result<(), String> {
    const AT: u64 = 0x5000_0000;
    const PRIVATE_ANON_FIXED: u64 = 0x32;
    let space = super::filemap::Space::new()?;
    space.enter();
    let got = sys6(9, [AT, 4096, 1, PRIVATE_ANON_FIXED, u64::MAX, 0]);
    check!(got == AT, "mmap gave {got:#x}");
    let trusted = crate::user_ptr::set_trust_kernel_pointers(false);
    let went = raw([input, AT, output, 0, 4, 0]);
    crate::user_ptr::set_trust_kernel_pointers(trusted);
    check!(went == no(EFAULT), "a read-only offset gave {went}");
    check!(position(output) == 4, "at {}", position(output));
    Ok(())
}

/// Within one file a copy may touch its source but not overlap it, also by a
/// hard link and another descriptor.
fn itself() -> Result<(), String> {
    let data = Data::new(0)?;
    for base in BASES {
        let path = format!("{base}/one");
        put(&path, b"abcdefgh")?;
        let (input, output) = (opened(&path, O_RDONLY)?, opened(&path, O_RDWR)?);
        let at = |from: u64, to: u64, len: u64| {
            let (mut from, mut to) = (from, to);
            copy((input, Some(&mut from)), (output, Some(&mut to)), len)
        };
        for (from, to, len) in [(0, 0, 1), (0, 3, 4), (3, 0, 4), (2, 3, 2)] {
            let got = at(from, to, len);
            check!(got == no(EINVAL), "{base}: {from} to {to}: {got}");
        }
        check!(at(0, 4, 4) == 4, "next to it");
        check!(slurp(&path)? == *b"abcdabcd", "next to it");
        // The source ends before the target starts.
        check!(at(6, 8, 100) == 2, "at the end");
        check!(slurp(&path)? == *b"abcdabcdcd", "at the end");
        close(input);
        close(output);
    }
    data.check_clean()
}

/// What may be one file where only names tell (`OpenFile::may_be`).
fn names_on_fat() -> Result<(), String> {
    use crate::fs::openfile::same_to_fat;
    for (one, other, same) in [
        ("/mnt/A.TXT", "/mnt/a.txt", true),
        ("/mnt/Été", "/mnt/été", true),
        ("/mnt/Dir/a", "/mnt/dir/a", true),
        ("/mnt/long name", "/mnt/LONGNA~1", true),
        ("/mnt/a", "/mnt/b", false),
    ] {
        check!(same_to_fat(one, other) == same, "{one} and {other}");
    }
    Ok(())
}

/// `CopyRange`: as the caller, by path, through links.
fn service() -> Result<(), String> {
    let data = Data::new(0)?;
    with_services(|client| {
        let say = |error: libmessenger::client::CallError| String::from(error.message());
        for (base, other) in ACROSS {
            let at = |name: &str| format!("{base}/{name}");
            let two = format!("{other}/two");
            let bytes = pattern_bytes(5, 300_000);
            put(&at("one"), &bytes)?;
            put(&two, b"")?;
            client.symlink("one", &at("link")).map_err(say)?;
            let whole = client.copy_range(&at("link"), 0, &two, 0, u64::MAX);
            check!(whole.map_err(say)? == 300_000, "{base}: whole");
            check!(slurp(&two)? == bytes, "{base}: whole");
            let end = client.copy_range(&at("one"), 300_000, &two, 0, 5);
            check!(end.map_err(say)? == 0, "{base}: the end");
            let go = |from: &str, to: &str| code(client.copy_range(from, 0, to, 0, 1));
            for (what, got, errno) in [
                ("no source", go(&at("none"), &two), 2),
                ("no target", go(&at("one"), &at("none")), 2),
                ("a directory", go(base, &two), 21),
                ("itself", go(&at("one"), &at("link")), 22),
                ("no path", go("one", &two), 22),
            ] {
                check!(got == errno, "{base}: {what} gave {got}");
            }
            // Root owns both, and others may only read the first.
            chmod(&at("one"), 0o644)?;
            chmod(&two, 0o600)?;
            credentials::set(task::KERNEL_TASK, Cred::new(1000, 1000, 0, 0, 0));
            let denied = [go(&at("one"), &two), go(&two, &at("one"))];
            credentials::set(task::KERNEL_TASK, Cred::ROOT);
            check!(denied == [13; 2], "{base}: another user: {denied:?}");
            for path in [at("link"), at("one"), two] {
                unlink(&path)?;
            }
        }
        Ok(())
    })?;
    data.check_clean()
}

/// Random ranges between two files against a model of both, and no descriptor
/// or page is left behind.
fn soak() -> Result<(), String> {
    let data = Data::new(0)?;
    let paths = ["/data/one", "/tmp/two"];
    let mut model = [pattern_bytes(1, 40_000), pattern_bytes(2, 30_000)];
    for (path, bytes) in paths.iter().zip(&model) {
        put(path, bytes)?;
    }
    let fds = [opened(paths[0], O_RDWR)?, opened(paths[1], O_RDWR)?];
    let mut seed = 0x5eed_c0b1_0000_0001u64;
    let mut next = |below: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 24) % below
    };
    for round in 0..3_000u32 {
        let (from, to) = (next(2) as usize, next(2) as usize);
        let (from_at, to_at) = (next(50_000), next(50_000));
        let len = next(20_000);
        let source = &model[from];
        let start = (from_at as usize).min(source.len());
        let end = (start + len as usize).min(source.len());
        let bytes = source[start..end].to_vec();
        let count = bytes.len() as u64;
        let overlap = from == to && from_at < to_at + count && to_at < from_at + count;
        let (mut a, mut b) = (from_at, to_at);
        let got = copy((fds[from], Some(&mut a)), (fds[to], Some(&mut b)), len);
        if count > 0 && overlap {
            check!(got == no(EINVAL), "round {round}: overlapping gave {got}");
            continue;
        }
        check!(got == count as i64, "round {round}: {got}, not {count}");
        check!((a, b) == (from_at + count, to_at + count), "round {round}");
        if count > 0 {
            let (at, target) = (to_at as usize, &mut model[to]);
            target.resize(target.len().max(at + bytes.len()), 0);
            target[at..at + bytes.len()].copy_from_slice(&bytes);
        }
        if round % 100 == 99 {
            for (path, bytes) in paths.iter().zip(&model) {
                check!(slurp(path)? == *bytes, "round {round}: {path} differs");
            }
        }
    }
    fds.into_iter().for_each(|fd| {
        close(fd);
    });
    unlink(paths[1])?;
    data.check_clean()
}
