//! `sendfile`: between files, to pipes and sockets, and of a stream.

use super::*;

pub(super) fn sendfile_files() -> Result<(), String> {
    let data = Data::new(0)?;
    for base in BASES {
        let (one, two) = (format!("{base}/one"), format!("{base}/two"));
        let bytes = pattern_bytes(9, 300_000);
        put(&one, &bytes)?;
        put(&two, b"hello")?;
        let (input, output) = (opened(&one, O_RDONLY)?, opened(&two, O_RDWR)?);
        seek(output, 5);
        check!(sendfile(output, input, None, 10) == 10, "{base}: ten");
        check!((position(input), position(output)) == (10, 15), "positions");
        let mut at = 290_000;
        let went = sendfile(output, input, Some(&mut at), 1 << 30);
        check!(went == 10_000 && at == 300_000, "{went} {at}");
        check!(
            (position(input), position(output)) == (10, 10_015),
            "positions"
        );
        let mut want = b"hello".to_vec();
        want.extend_from_slice(&bytes[..10]);
        want.extend_from_slice(&bytes[290_000..]);
        check!(slurp(&two)? == want, "{base}: contents");
        // One description at both ends moves once, and may overlap itself.
        seek(output, 0);
        check!(sendfile(output, output, None, 5) == 5, "{base}: itself");
        check!(position(output) == 5, "{base}: {}", position(output));
        check!(slurp(&two)? == want, "{base}: itself");
        close(input);
        close(output);
    }
    data.check_clean()
}

fn pair(kind: u64) -> Result<(u64, u64), String> {
    const SYS_SOCKETPAIR: u64 = 53;
    let mut ends = [0i32; 2];
    let got = syscall(SYS_SOCKETPAIR, 1, kind, 0, ends.as_mut_ptr() as u64);
    check!(got == 0, "socketpair gave {got:#x}");
    Ok((ends[0] as u64, ends[1] as u64))
}

/// Everything there is to read at `fd`, which does not wait.
fn drain(fd: u64) -> Vec<u8> {
    let (mut got, mut buf) = (Vec::new(), vec![0u8; 100_000]);
    let into = buf.as_mut_ptr() as u64;
    while let Ok(count) = usize::try_from(syscall(SYS_READ, fd, into, 100_000, 0) as i64) {
        if count == 0 {
            break;
        }
        got.extend_from_slice(&buf[..count]);
    }
    got
}

/// A socket that keeps messages whole takes a file larger than it holds.
pub(super) fn whole_messages() -> Result<(), String> {
    const SEQPACKET: u64 = 5;
    let data = Data::new(0)?;
    let bytes = pattern_bytes(7, 200_000);
    put("/data/one", &bytes)?;
    let input = opened("/data/one", O_RDONLY)?;
    let (ours, theirs) = pair(SEQPACKET | NONBLOCK)?;
    let mut got = Vec::new();
    for _ in 0..100 {
        let went = sendfile(ours, input, None, 1 << 20);
        check!(went >= 0 || went == no(EAGAIN), "sendfile gave {went}");
        got.extend_from_slice(&drain(theirs));
        if went == 0 {
            break;
        }
    }
    check!(got == bytes, "{} bytes, or others, came out", got.len());
    for fd in [input, ours, theirs] {
        close(fd);
    }
    data.check_clean()
}

/// What a stream gives goes on as far as it is there, and no more is waited for.
pub(super) fn of_a_stream() -> Result<(), String> {
    const SYS_FCNTL: u64 = 72;
    const SETFL: u64 = 4;
    let mut pipes = [[0i32; 2]; 2];
    for ends in &mut pipes {
        let at = ends.as_mut_ptr() as u64;
        check!(syscall(SYS_PIPE2, at, 0, 0, 0) == 0, "pipe2");
    }
    let [from, to] = pipes.map(|ends| ends.map(|fd| fd as u64));
    let bytes = pattern_bytes(4, 30_001);
    let at = bytes.as_ptr() as u64;
    check!(
        syscall(SYS_WRITE, from[1], at, 30_001, 0) == 30_001,
        "write"
    );
    let went = sendfile(to[1], from[0], None, 1 << 20);
    check!(went == 30_001, "sendfile gave {went}");
    syscall(SYS_FCNTL, to[0], SETFL, NONBLOCK, 0);
    check!(drain(to[0]) == bytes, "other bytes came out");
    from.into_iter().chain(to).for_each(|fd| {
        close(fd);
    });
    Ok(())
}

/// What a pipe that does not wait has no room for stays in the file.
pub(super) fn full_pipe() -> Result<(), String> {
    let data = Data::new(0)?;
    let bytes = pattern_bytes(1, 200_000);
    put("/data/one", &bytes)?;
    let input = opened("/data/one", O_RDONLY)?;
    let mut pipe = [0i32; 2];
    let ends = pipe.as_mut_ptr() as u64;
    check!(syscall(SYS_PIPE2, ends, NONBLOCK, 0, 0) == 0, "pipe2");
    let (reader, writer) = (pipe[0] as u64, pipe[1] as u64);
    let mut got = Vec::new();
    let mut full = 0;
    let mut buf = vec![0u8; 100_000];
    loop {
        let went = sendfile(writer, input, None, 1 << 20);
        if went > 0 {
            continue;
        }
        check!(went == 0 || went == no(EAGAIN), "sendfile gave {went}");
        full += u32::from(went < 0);
        let into = buf.as_mut_ptr() as u64;
        while let Ok(count) = usize::try_from(syscall(SYS_READ, reader, into, 100_000, 0) as i64) {
            got.extend_from_slice(&buf[..count]);
        }
        check!(position(input) == got.len() as u64, "the file is ahead");
        if went == 0 {
            break;
        }
    }
    check!(full > 0, "the pipe was never full");
    check!(got == bytes, "other bytes came out");
    for fd in [input, reader, writer] {
        close(fd);
    }
    data.check_clean()
}
