//! The pty drain's caps, against a scripted reader.

use super::*;
use std::io::{self, ErrorKind};

/// Endless output, as a flooding program makes.
struct Flood;

impl Read for Flood {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        buf.fill(b'x');
        Ok(buf.len())
    }
}

/// `left` bytes, then what `then` says (`UnexpectedEof` is a clean EOF).
struct Script {
    left: usize,
    then: ErrorKind,
}

impl Read for Script {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.left == 0 {
            return match self.then {
                ErrorKind::UnexpectedEof => Ok(0),
                kind => Err(kind.into()),
            };
        }
        let n = self.left.min(buf.len());
        self.left -= n;
        Ok(n)
    }
}

const LONG: Duration = Duration::from_secs(60);

#[test]
fn a_flood_is_cut_at_the_byte_cap_and_the_terminal_lives() {
    let mut hung = false;
    let out = drain_from(&mut Flood, &mut hung, 10_000, LONG);
    assert!(
        (10_000..10_000 + 4096).contains(&out.len()),
        "{}",
        out.len()
    );
    assert!(!hung, "more may still come");
}

#[test]
fn a_spent_budget_reads_nothing_more() {
    let mut hung = false;
    assert!(drain_from(&mut Flood, &mut hung, usize::MAX, Duration::ZERO).is_empty());
    assert!(!hung);
}

#[test]
fn would_block_ends_a_drain_with_everything_that_was_there() {
    let mut hung = false;
    let mut pty = Script {
        left: 5000,
        then: ErrorKind::WouldBlock,
    };
    assert_eq!(drain_from(&mut pty, &mut hung, 1 << 20, LONG).len(), 5000);
    assert!(!hung);
}

#[test]
fn eof_and_errors_hang_up_after_the_data() {
    for then in [ErrorKind::UnexpectedEof, ErrorKind::Other] {
        let mut hung = false;
        let mut pty = Script { left: 10, then };
        assert_eq!(drain_from(&mut pty, &mut hung, 1 << 20, LONG).len(), 10);
        assert!(hung);
    }
}
