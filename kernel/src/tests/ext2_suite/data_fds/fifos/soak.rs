//! Soaks: nodes, opens, waits and messages in numbers, which must give back
//! every block, inode, pipe, descriptor and task.

use super::waiting::{finished, waiting};
use super::*;
use crate::ipc::channels;
use crate::tests::vfs_client::{code, with_services};
use messenger_generated::os_lazy_vfs_v1 as wire;

const ROUNDS: usize = 400;
const RECORDS: u32 = 20_000;
const WAITS: usize = 200;
const CALLS: usize = 1500;

fn usage() -> Result<((u64, u64), (u64, u64)), String> {
    Ok((free_space()?, tmp_usage()?))
}

/// Make, open by several, unlink while open, make again under the name.
pub fn cycles() -> Result<(), String> {
    let data = Data::new(0)?;
    let before = usage()?;
    for round in 0..ROUNDS {
        for base in BASES {
            let path = format!("{base}/p{}", round % 5);
            fifo(&path)?;
            let (reader, writer) = both(&path)?;
            check!(write(writer, &[round as u8; 700]) == 700, "{round}");
            unlink(&path)?;
            fifo(&path)?;
            let next = end(&path, O_RDWR | O_NONBLOCK)?;
            check!(read(next, 1) == Err(errno(EAGAIN)), "{round}: mixed up");
            if round % 2 == 0 {
                check!(read(reader, 700).map(|d| d.len()) == Ok(700), "{round}");
            }
            for fd in [reader, writer, next] {
                close(fd);
            }
            check!(fifo::live() == 0, "{round}: {} left", fifo::live());
            unlink(&path)?;
        }
    }
    check!(usage()? == before, "{before:?} -> {:?}", usage()?);
    nothing_open()?;
    data.check_clean()
}

/// Records from two writers come out whole and in each writer's order.
pub fn traffic() -> Result<(), String> {
    let data = Data::new(0)?;
    fifo("/tmp/p")?;
    let (reader, one) = both("/tmp/p")?;
    let writers = [one, end("/tmp/p", O_WRONLY)?];
    for fd in writers {
        syscall(SYS_FCNTL, fd, F_SETFL, O_NONBLOCK, 0);
    }
    let (mut sent, mut seen) = ([0u32; 2], [0u32; 2]);
    while seen.iter().sum::<u32>() < RECORDS {
        for (who, fd) in writers.into_iter().enumerate() {
            while sent[who] < RECORDS / 2 {
                // 8 bytes of header, then as many as the number says.
                let mut record = vec![who as u8; 8 + (sent[who] % 600) as usize];
                record[..4].copy_from_slice(&sent[who].to_le_bytes());
                let got = write(fd, &record);
                if got == errno(EAGAIN) {
                    break;
                }
                check!(got == record.len() as u64, "cut to {got}");
                sent[who] += 1;
            }
        }
        while let Ok(head) = read(reader, 8) {
            check!(head.len() == 8, "a header of {}", head.len());
            let number = u32::from_le_bytes([head[0], head[1], head[2], head[3]]);
            let who = usize::from(head[4]);
            check!(who < 2 && number == seen[who], "{who}: {number}");
            let rest = (number % 600) as usize;
            if rest > 0 {
                let body = read(reader, rest).map_err(|e| format!("{e:#x}"))?;
                check!(body == vec![who as u8; rest], "{who}: {number} mixed");
            }
            seen[who] += 1;
        }
    }
    for fd in [reader, writers[0], writers[1]] {
        close(fd);
    }
    unlink("/tmp/p")?;
    nothing_open()?;
    data.check_clean()
}

/// Opens that wait, met or interrupted in turn.
pub fn waits() -> Result<(), String> {
    let data = Data::new(0)?;
    fifo("/tmp/p")?;
    let free = task::free_slots();
    for round in 0..WAITS {
        let (wants, meets) = match round % 2 {
            0 => (O_RDONLY, O_WRONLY),
            _ => (O_WRONLY, O_RDONLY),
        };
        let thread = waiting("/tmp/p", wants)?;
        let met = round % 3 != 0;
        if met {
            close(end("/tmp/p", meets | O_NONBLOCK)?);
        } else {
            task::harness::interrupt(thread);
        }
        let opened = finished(thread);
        check!((opened < 64) == met, "round {round}: {opened:#x}");
        nothing_open()?;
    }
    check!(
        task::free_slots() == free,
        "{} slots after, {free} before",
        task::free_slots()
    );
    unlink("/tmp/p")?;
    data.check_clean()
}

pub fn service() -> Result<(), String> {
    let data = Data::new(0)?;
    let before = usage()?;
    with_services(|client| {
        for round in 0..CALLS {
            let path = format!("{}/p{}", BASES[round % 2], round % 7);
            check!(code(client.make_fifo(&path, 0o600)) == 0, "{round}: make");
            let fd = client
                .open_fifo(&path, wire::FIFO_ACCESS_BOTH)
                .map_err(|e| format!("{round}: open: {e:?}"))?;
            let sent = vec![round as u8; 1 + round % 4096];
            check!(code(client.write_fifo(fd, &sent)) == 0, "{round}");
            let got = client.read_fifo(fd, 4096).map_err(|e| format!("{e:?}"))?;
            check!(got == sent, "{round}: {} bytes", got.len());
            unlink(&path)?;
            check!(code(client.close_fifo(fd)) == 0, "{round}: close");
        }
        check!(
            channels::harness::live_transactions() == 0,
            "{} transactions left",
            channels::harness::live_transactions()
        );
        Ok(())
    })?;
    check!(usage()? == before, "{before:?} -> {:?}", usage()?);
    nothing_open()?;
    data.check_clean()
}
