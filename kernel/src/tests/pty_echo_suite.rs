//! Pseudo-terminal echo under output pressure: a program that keeps the
//! master's output queue full (`yes` in the Terminal) must not crowd out the
//! echo of what is typed meanwhile. Echo has a reserve above
//! [`OUTPUT_CAPACITY`] that program output never takes; past the reserve
//! (a master that stopped reading) echo is dropped and counted.

use super::*;
use crate::ipc::pipe::POLLOUT;
use crate::tty::pty::{self, Pty, ECHO_RESERVE, OUTPUT_CAPACITY};
use alloc::sync::Arc;
use alloc::vec::Vec;

fn fresh() -> Result<(), String> {
    task::register_kernel();
    task::harness::reset();
    task::harness::switch_current(task::KERNEL_TASK);
    check!(Pty::live() == 0, "a pty from an earlier test is alive");
    Ok(())
}

/// A canonical, echoing pair (the default termios), both sides held.
fn echo_pair() -> Result<Arc<Pty>, String> {
    let pty = Pty::open_master((0, 0)).ok_or("open_master")?;
    pty.acquire(true);
    pty.set_locked(false);
    pty.acquire(false);
    Ok(pty)
}

/// Release both sides and check the pair is gone.
fn close(pty: Arc<Pty>) -> Result<(), String> {
    pty.release(false);
    pty.release(true);
    drop(pty);
    check!(Pty::live() == 0, "a pty leaked");
    Ok(())
}

/// Write the flood's `y` until the slave would block, at most `limit`
/// bytes; the bytes queued.
fn flood(pty: &Pty, limit: usize) -> Result<usize, String> {
    let chunk = [b'y'; 700];
    let mut queued = 0;
    while queued < limit {
        let want = chunk.len().min(limit - queued);
        match pty.slave_write(&chunk[..want], true) {
            Ok(n) => queued += n,
            Err(pty::Error::WouldBlock) => break,
            Err(error) => return Err(format!("flood: {error:?}")),
        }
    }
    Ok(queued)
}

/// Read up to `limit` bytes of the master's output (all of it: `usize::MAX`).
fn drain(pty: &Pty, limit: usize) -> Vec<u8> {
    let (mut all, mut buf) = (Vec::new(), [0u8; 1024]);
    while all.len() < limit {
        let want = buf.len().min(limit - all.len());
        match pty.master_read(&mut buf[..want], true) {
            Ok(n) => all.extend_from_slice(&buf[..n]),
            Err(_) => break,
        }
    }
    all
}

/// What the master read, without the flood: the echo.
fn echo_of(out: &[u8]) -> Vec<u8> {
    out.iter().copied().filter(|&byte| byte != b'y').collect()
}

/// Whether the program (the slave) may write now.
fn slave_writable(pty: &Pty) -> bool {
    pty.poll_gen(false, POLLOUT).0 & POLLOUT != 0
}

/// Keys typed while a flood holds the output full are all echoed, in order,
/// after what was queued; the flood itself stays held at the capacity.
pub fn pty_echo_under_flood() -> Result<(), String> {
    fresh()?;
    let pty = echo_pair()?;
    let dropped = pty::echo_dropped();
    check!(
        flood(&pty, usize::MAX)? == OUTPUT_CAPACITY,
        "the flood did not fill the queue"
    );
    check!(!slave_writable(&pty), "a full queue reports POLLOUT");
    let typed = b"echo abcdefghijklmnopqrstuvwxz0123456789";
    for &key in typed {
        check!(pty.master_write(&[key], true) == Ok(1), "key {key:#x}");
    }
    check!(
        pty.queued(true) == OUTPUT_CAPACITY + typed.len(),
        "queued {} after typing",
        pty.queued(true)
    );
    check!(
        pty.slave_write(b"y", true) == Err(pty::Error::WouldBlock),
        "program output took the echo's reserve"
    );
    check!(!slave_writable(&pty), "the echo gave the slave POLLOUT");
    let out = drain(&pty, usize::MAX);
    check!(
        out.len() == OUTPUT_CAPACITY + typed.len(),
        "read {}",
        out.len()
    );
    check!(
        out.ends_with(typed),
        "the echo is not after the flood, in order"
    );
    check!(pty::echo_dropped() == dropped, "echo was dropped");
    // Enter: its echo too, and the shell gets the whole line.
    check!(flood(&pty, usize::MAX)? == OUTPUT_CAPACITY, "refill");
    check!(pty.master_write(b"\r", true) == Ok(1), "Enter");
    let mut line = [0u8; 64];
    let n = pty
        .slave_read(&mut line, true)
        .map_err(|e| format!("{e:?}"))?;
    check!(n > 0, "the shell read nothing");
    check!(line[..n - 1] == typed[..] && line[n - 1] == b'\n', "line");
    check!(drain(&pty, usize::MAX).ends_with(b"\r\n"), "Enter's echo");
    close(pty)
}

/// A master that stops reading: echo fills the reserve and no further, the
/// rest is dropped and counted, what was kept arrives in order, and once the
/// master reads again echo flows as before.
pub fn pty_echo_reserve_bound() -> Result<(), String> {
    fresh()?;
    let pty = echo_pair()?;
    let dropped = pty::echo_dropped();
    check!(flood(&pty, usize::MAX)? == OUTPUT_CAPACITY, "fill");
    // Lines the shell reads at once, so input never waits: only echo grows.
    let (line, mut expected, mut buf) = (b"abc\n", Vec::new(), [0u8; 16]);
    while expected.len() < ECHO_RESERVE + 1000 {
        check!(pty.master_write(line, true) == Ok(4), "typing");
        check!(pty.slave_read(&mut buf, true) == Ok(4), "the shell's read");
        expected.extend_from_slice(b"abc\r\n");
    }
    check!(
        pty.queued(true) == OUTPUT_CAPACITY + ECHO_RESERVE,
        "queued {}",
        pty.queued(true)
    );
    let lost = pty::echo_dropped() - dropped;
    check!(
        lost == (expected.len() - ECHO_RESERVE) as u64,
        "{lost} dropped of {}",
        expected.len()
    );
    check!(
        pty.slave_write(b"y", true) == Err(pty::Error::WouldBlock),
        "a slave wrote past the capacity"
    );
    // Reading the reserve alone gives the program no room yet...
    let out = drain(&pty, ECHO_RESERVE);
    check!(!slave_writable(&pty), "POLLOUT while over the capacity");
    check!(
        pty.slave_write(b"y", true) == Err(pty::Error::WouldBlock),
        "a slave wrote while over the capacity"
    );
    // ...reading one byte more does.
    let mut out = [out, drain(&pty, 1)].concat();
    check!(slave_writable(&pty), "no POLLOUT once under the capacity");
    out.extend(drain(&pty, usize::MAX));
    check!(
        echo_of(&out) == expected[..ECHO_RESERVE],
        "the kept echo is not the oldest, in order"
    );
    check!(
        pty.master_write(b"q", true) == Ok(1),
        "type after the drain"
    );
    check!(drain(&pty, usize::MAX) == b"q", "echo after the drain");
    check!(pty::echo_dropped() - dropped == lost, "dropped more");
    close(pty)
}

/// xorshift64: the soak's choices, reproducible.
struct Rng(u64);

impl Rng {
    fn next(&mut self, below: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % below
    }
}

/// One pair through `rounds` rounds of flood, typing, the shell reading lines
/// and a master reading at its own pace: every echoed byte arrives, in order,
/// every line reaches the shell, and the queue never passes its bound.
fn soak_pair(rng: &mut Rng, rounds: usize) -> Result<usize, String> {
    let pty = echo_pair()?;
    let (mut expected, mut got, mut buf) = (Vec::new(), Vec::new(), [0u8; 64]);
    let mut full_rounds = 0;
    for round in 0..rounds {
        flood(&pty, rng.next(9000) as usize)?;
        full_rounds += usize::from(pty.queued(true) >= OUTPUT_CAPACITY);
        let len = 1 + rng.next(30) as usize;
        let mut line: Vec<u8> = (0..len).map(|_| b'a' + rng.next(24) as u8).collect();
        line.push(b'\n');
        let n = pty.master_write(&line, true);
        check!(n == Ok(line.len()), "round {round}: typing took {n:?}");
        expected.extend_from_slice(&line[..len]);
        expected.extend_from_slice(b"\r\n");
        let n = pty.slave_read(&mut buf, true);
        check!(n == Ok(line.len()), "round {round}: the shell read {n:?}");
        check!(buf[..line.len()] == line[..], "round {round}: line");
        check!(
            pty.queued(true) <= OUTPUT_CAPACITY + ECHO_RESERVE,
            "round {round}: queued {}",
            pty.queued(true)
        );
        if rng.next(3) != 0 {
            got.extend(echo_of(&drain(&pty, rng.next(9000) as usize)));
        }
    }
    got.extend(echo_of(&drain(&pty, usize::MAX)));
    check!(
        got == expected,
        "{} of {} echo bytes, in order",
        got.len(),
        expected.len()
    );
    close(pty)?;
    Ok(full_rounds)
}

/// Many pairs, thousands of flood-and-type rounds: no echo lost while the
/// master keeps reading, nothing leaked.
pub fn pty_echo_soak() -> Result<(), String> {
    fresh()?;
    let dropped = pty::echo_dropped();
    let mut rng = Rng(0x2545_f491_4f6c_dd1d);
    let mut full_rounds = 0;
    for _ in 0..40 {
        full_rounds += soak_pair(&mut rng, 250)?;
    }
    check!(
        full_rounds > 1000,
        "the flood filled the queue in {full_rounds} rounds"
    );
    check!(pty::echo_dropped() == dropped, "echo was dropped");
    Ok(())
}

pub(super) const CASES: &[(&str, Test)] = &[
    ("pty_echo_under_flood", pty_echo_under_flood),
    ("pty_echo_reserve_bound", pty_echo_reserve_bound),
    ("pty_echo_soak", pty_echo_soak),
];
