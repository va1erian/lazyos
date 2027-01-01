//! The system calls where nobody waits.

use super::*;

const DUP: u64 = 32;

/// Highest priority first, oldest first within one, whole messages with their
/// lengths, the empty one too.
pub fn priority_order() -> Result<(), String> {
    world(|| {
        let fd = make("order", 8, 16)?;
        let sent: [(&[u8], u32); 6] = [
            (b"low", 1),
            (b"first", 5),
            (b"", 0),
            (b"second", 5),
            (b"top", 32767),
            (b"third", 5),
        ];
        for (data, priority) in sent {
            check!(send(fd, data, priority) == Ok(0), "send {data:?}");
        }
        let want: [(u32, &[u8]); 6] = [
            (32767, b"top"),
            (5, b"first"),
            (5, b"second"),
            (5, b"third"),
            (1, b"low"),
            (0, b""),
        ];
        for (priority, data) in want {
            let got = receive(fd, 16);
            check!(got == Ok((priority, data.to_vec())), "{data:?}: {got:?}");
        }
        // Nobody has to ask for the priority.
        check!(send(fd, b"x", 3) == Ok(0), "send");
        let mut room = [0u8; 16];
        let got = sys(MQ_RECEIVE, &[fd, room.as_mut_ptr() as u64, 16, 0, 0]);
        check!(got == Ok(1) && room[0] == b'x', "no priority: {got:?}");
        Ok(())
    })
}

/// Who gets which queue, and that the descriptor goes at `execve`.
pub fn open_flags() -> Result<(), String> {
    const FCNTL: u64 = 72;
    const F_GETFD: u64 = 1;
    const F_GETFL: u64 = 3;
    world(|| {
        check!(open("q", O_RDWR, 0, None) == Err(ENOENT), "none yet");
        let one = make("q", 2, 8)?;
        let again = open("q", O_CREAT | O_EXCL | O_RDWR, 0o600, None);
        check!(again == Err(EEXIST), "O_EXCL gave {again:?}");
        // The queue there keeps its sizes, whatever is asked.
        let reader = open("q", O_CREAT | O_RDONLY, 0o600, Some((5, 5))).map_err(errno)?;
        check!(attributes(reader) == Ok([0, 2, 8, 0]), "other sizes");
        let writer = open("q", O_WRONLY | O_NONBLOCK, 0, None).map_err(errno)?;
        check!(send(writer, b"a", 0) == Ok(0), "send");
        check!(receive(writer, 8) == Err(EBADF), "received by a writer");
        check!(send(reader, b"a", 0) == Err(EBADF), "sent by a reader");
        check!(receive(reader, 8) == Ok((0, b"a".to_vec())), "receive");
        check!(sys(FCNTL, &[one, F_GETFD]) == Ok(1), "it stays at execve");
        let flags = [one, reader, writer].map(|fd| sys(FCNTL, &[fd, F_GETFL]));
        let want = [Ok(O_RDWR), Ok(O_RDONLY), Ok(O_WRONLY | O_NONBLOCK)];
        check!(flags == want, "F_GETFL {flags:?}");
        // Without an attribute, Linux's defaults.
        let plain = open("plain", O_CREAT | O_RDWR, 0o600, None).map_err(errno)?;
        check!(attributes(plain) == Ok([0, 10, 8192, 0]), "the defaults");
        check!(open("q", 3, 0, None) == Err(EINVAL), "access mode 3");
        Ok(())
    })
}

pub fn refusals() -> Result<(), String> {
    world(|| {
        let long = "n".repeat(255);
        let fd = make(&long, 1, 8)?;
        let new = |name: &str, limits| open(name, O_CREAT | O_RDWR, 0o600, limits);
        let cases = [
            ("empty name", new("", None), ENOENT),
            ("slash", new("a/b", None), EACCES),
            ("dot", new(".", None), EACCES),
            ("dots", new("..", None), EACCES),
            ("256 bytes", new(&"n".repeat(256), None), ENAMETOOLONG),
            ("4000 bytes", new(&"n".repeat(4000), None), ENAMETOOLONG),
            ("no messages", new("x", Some((0, 8))), EINVAL),
            ("no bytes", new("x", Some((1, 0))), EINVAL),
            ("negative", new("x", Some((-1, -1))), EINVAL),
            ("messages", new("x", Some((11, 8))), EINVAL),
            ("size", new("x", Some((1, 8193))), EINVAL),
            ("huge", new("x", Some((i64::MAX, i64::MAX))), EINVAL),
            ("unlink none", unlink("x"), ENOENT),
            ("too long", send(fd, b"123456789", 0), EMSGSIZE),
            ("priority", send(fd, b"", 32768), EINVAL),
            ("short buffer", receive(fd, 7).map(|_| 0), EMSGSIZE),
            ("bad fd", send(99, b"", 0), EBADF),
            ("a terminal", send(0, b"", 0), EBADF),
            ("read", sys(0, &[fd, fd, 0]), EINVAL),
            ("write", sys(1, &[fd, fd, 0]), EINVAL),
        ];
        for (what, got, want) in cases {
            check!(got == Err(want), "{what}: {got:?}, not {want}");
        }
        check!(attributes(0) == Err(EBADF), "mq_getattr of a terminal");
        check!(attributes(fd) == Ok([0, 1, 8, 0]), "something got in");
        Ok(())
    })
}

/// Pointers of the program's are checked, and nothing is half done.
pub fn bad_pointers() -> Result<(), String> {
    const BAD: u64 = 0xffff_8000_0000_0000;
    world(|| {
        let fd = make("q", 2, 8)?;
        check!(send(fd, b"stays", 0) == Ok(0), "send");
        let cases = [
            ("name", sys_checked(MQ_OPEN, &[BAD, O_RDWR, 0, 0])),
            ("unlink", sys_checked(MQ_UNLINK, &[BAD])),
            ("data", sys_checked(MQ_SEND, &[fd, BAD, 4, 0, 0])),
            ("until", sys_checked(MQ_SEND, &[fd, 0, 0, 0, BAD])),
            ("notify", sys_checked(MQ_NOTIFY, &[fd, BAD])),
            ("new", sys_checked(MQ_GETSETATTR, &[fd, BAD, 0])),
            ("old", sys_checked(MQ_GETSETATTR, &[fd, 0, BAD])),
            ("attr", sys_checked(MQ_OPEN, &[BAD, O_CREAT, 0, BAD])),
        ];
        for (what, got) in cases {
            check!(got == Err(EFAULT), "{what}: {got:?}");
        }
        check!(attributes(fd) == Ok([0, 2, 8, 1]), "the queue changed");
        // As on Linux, the message is taken before it is put down.
        let got = sys_checked(MQ_RECEIVE, &[fd, BAD, 8, 0, 0]);
        check!(got == Err(EFAULT), "receive: {got:?}");
        check!(attributes(fd) == Ok([0, 2, 8, 0]), "the message stayed");
        Ok(())
    })
}

/// `O_NONBLOCK` is the description's: `dup` shares it, another open does not.
fn attributes_shared(fd: u64) -> Result<(), String> {
    let copy = sys(32, &[fd]).map_err(errno)?;
    let apart = open("q", O_RDWR, 0, None).map_err(errno)?;
    let flags = [O_NONBLOCK as i64, 99, 99, 99, 0, 0, 0, 0];
    let mut old = [-1i64; 8];
    let (new, out) = (flags.as_ptr() as u64, old.as_mut_ptr() as u64);
    check!(sys(MQ_GETSETATTR, &[fd, new, out]) == Ok(0), "mq_setattr");
    check!(old[..4] == [0, 2, 8, 0], "the old ones: {old:?}");
    let set = O_NONBLOCK as i64;
    check!(attributes(copy) == Ok([set, 2, 8, 0]), "the copy");
    check!(attributes(apart) == Ok([0, 2, 8, 0]), "the other open");
    check!(receive(copy, 8) == Err(EAGAIN), "it would wait");
    Ok(())
}

fn attributes_and_stat(fd: u64) -> Result<(), String> {
    const FSTAT: u64 = 5;
    let mut stat = [0u32; 36];
    let got = sys(FSTAT, &[fd, stat.as_mut_ptr() as u64]);
    check!(got == Ok(0), "fstat {got:?}");
    // `st_mode`, `st_uid` and `st_gid` follow the three first longs.
    check!(stat[6..9] == [0o100_600, 0, 0], "{:?}", &stat[6..9]);
    let bad = [1i64, 0, 0, 0, 0, 0, 0, 0];
    let got = sys(MQ_GETSETATTR, &[fd, bad.as_ptr() as u64, 0]);
    check!(got == Err(EINVAL), "another flag: {got:?}");
    Ok(())
}

pub fn attribute_calls() -> Result<(), String> {
    world(|| {
        let fd = make("q", 2, 8)?;
        attributes_shared(fd)?;
        attributes_and_stat(fd)
    })
}

/// The mode says who sends and who receives, and the owner alone removes.
pub fn permissions() -> Result<(), String> {
    world(|| {
        let me = task::current();
        credentials::set(me, USER);
        // The maker has it open both ways whatever the mode says.
        let mine = open("drop", O_CREAT | O_RDWR, 0o422, None).map_err(errno)?;
        check!(send(mine, b"a", 0) == Ok(0), "the maker sends");
        check!(open("drop", O_WRONLY, 0, None) == Err(EACCES), "0422 write");
        let masked = open("masked", O_CREAT | O_RDWR, 0o666, None).map_err(errno)?;
        credentials::set(me, OTHER);
        check!(open("drop", O_RDONLY, 0, None) == Err(EACCES), "0422 read");
        check!(open("drop", O_RDWR, 0, None) == Err(EACCES), "0422 both");
        let refused = open("drop", O_CREAT | O_RDONLY, 0o666, None);
        check!(refused == Err(EACCES), "O_CREAT goes round: {refused:?}");
        check!(open("masked", O_WRONLY, 0, None) == Err(EACCES), "umask");
        check!(open("masked", O_RDONLY, 0, None).is_ok(), "0644 read");
        check!(unlink("drop") == Err(EPERM), "a stranger removed it");
        credentials::set(me, USER);
        check!(unlink("drop") == Ok(0), "the owner");
        check!(unlink("masked") == Ok(0), "the owner");
        check!(close(masked) == Ok(0), "close");
        Ok(())
    })
}

/// A name taken away leaves the queue to those who have it, and is free.
pub fn outlives_its_name() -> Result<(), String> {
    world(|| {
        let old = make("q", 2, 8)?;
        check!(send(old, b"old", 0) == Ok(0), "send");
        check!(unlink("q") == Ok(0), "unlink");
        check!(unlink("q") == Err(ENOENT), "unlink twice");
        let new = make("q", 1, 8)?;
        check!(attributes(new) == Ok([0, 1, 8, 0]), "the new one");
        check!(receive(old, 8) == Ok((0, b"old".to_vec())), "the old one");
        check!(mqueue::usage(0).0 == 2, "{:?}", mqueue::usage(0));
        check!(close(old) == Ok(0), "close");
        check!(mqueue::usage(0).0 == 1, "it stayed: {:?}", mqueue::usage(0));
        // With nobody there, its messages wait.
        check!(send(new, b"kept", 0) == Ok(0), "send");
        check!(close(new) == Ok(0), "close");
        let back = open("q", O_RDONLY, 0, None).map_err(errno)?;
        check!(receive(back, 8) == Ok((0, b"kept".to_vec())), "kept");
        Ok(())
    })
}

/// One user's share, which other users' queues do not take from, and how many
/// there are in all.
pub fn limits() -> Result<(), String> {
    world(|| {
        let me = task::current();
        credentials::set(me, USER);
        let mut made = 0;
        let refused = loop {
            match open(&format!("big{made}"), O_CREAT | O_RDWR, 0o600, None) {
                Ok(fd) => check!(close(fd) == Ok(0), "close"),
                Err(error) => break error,
            }
            made += 1;
        };
        check!(refused == EMFILE && made == 9, "{made}, then {refused}");
        check!(mqueue::usage(USER.uid).1 <= USER_BYTES, "over the share");
        credentials::set(me, OTHER);
        let other = open("other", O_CREAT | O_RDWR, 0o600, None);
        check!(other.is_ok(), "another user: {other:?}");
        credentials::set(me, USER);
        check!(unlink("big0") == Ok(0), "unlink");
        let again = open("again", O_CREAT | O_RDWR, 0o600, None);
        check!(again.is_ok(), "after one went: {again:?}");

        credentials::set(me, OTHER);
        let small = |index| open(&format!("s{index}"), O_CREAT | O_RDWR, 0o600, Some((1, 1)));
        // One of them is there, and is open.
        for index in 1..USER_QUEUES {
            let fd = small(index).map_err(errno)?;
            check!(close(fd) == Ok(0), "close");
        }
        let more = small(USER_QUEUES);
        check!(more == Err(EMFILE), "over the number: {more:?}");
        credentials::set(me, USER);
        check!(small(0).is_ok(), "one user stopped another");
        Ok(())
    })
}

/// A descriptor there is no room for leaves no queue behind.
pub fn no_descriptor() -> Result<(), String> {
    world(|| {
        let there = make("there", 1, 8)?;
        check!(send(there, b"a", 0) == Ok(0), "send");
        while sys(DUP, &[0]).is_ok() {}
        let flags = O_CREAT | O_RDWR;
        check!(open("new", flags, 0o600, None) == Err(EMFILE), "a new one");
        check!(mqueue::usage(0).0 == 1, "it stayed");
        check!(
            open("there", flags, 0o600, None) == Err(EMFILE),
            "an old one"
        );
        check!(mqueue::usage(0).0 == 1, "the old one went");
        check!(receive(there, 8).is_ok(), "its message went");
        Ok(())
    })
}

/// `poll` says when to receive and when to send.
pub fn poll() -> Result<(), String> {
    const POLL: u64 = 7;
    const POLLIN: u64 = 1;
    const POLLOUT: u64 = 4;
    let ready = |fd: u64| {
        let mut entry = fd | (POLLIN | POLLOUT) << 32;
        let got = sys(POLL, &[&mut entry as *mut u64 as u64, 1, 0]);
        got.map(|_| entry >> 48)
    };
    world(|| {
        let fd = make("q", 1, 8)?;
        check!(ready(fd) == Ok(POLLOUT), "empty: {:?}", ready(fd));
        check!(send(fd, b"a", 0) == Ok(0), "send");
        check!(ready(fd) == Ok(POLLIN), "full: {:?}", ready(fd));
        check!(receive(fd, 8).is_ok(), "receive");
        check!(ready(fd) == Ok(POLLOUT), "empty again");
        Ok(())
    })
}
