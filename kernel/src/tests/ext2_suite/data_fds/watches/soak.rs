//! Sustained load: nothing is lost, and watchers give back what they took.

use super::service::{say, with_client};
use super::*;
use crate::fs::watch::{CREATE, DELETE, MOVED_FROM, MOVED_TO};

/// A directory followed by its events alone stays the same as the directory.
pub fn changes() -> Result<(), String> {
    const ROUNDS: u32 = 6_000;
    on_both(|dir| {
        let fd = watcher()?;
        mark(fd, dir, CREATE | DELETE | MOVED_FROM | MOVED_TO)?;
        let mut seen: Vec<String> = Vec::new();
        let mut random = 0x9E37_79B9u32;
        for round in 0..ROUNDS {
            random ^= random << 13;
            random ^= random >> 17;
            random ^= random << 5;
            let name = |bits: u32| format!("{dir}/f{}", bits % 9);
            let (one, other) = (name(random >> 8), name(random >> 16));
            match random % 3 {
                0 => drop(put(&one, b"")),
                1 => drop(path_call(SYS_UNLINK, &one, 0)),
                _ => drop(two(SYS_RENAME, &one, &other)),
            }
            if round % 64 != 0 {
                continue;
            }
            for (_, kind, _, name) in told(fd)? {
                seen.retain(|there| *there != name);
                match kind {
                    CREATE | MOVED_TO => seen.push(name),
                    DELETE | MOVED_FROM => {}
                    _ => return Err(format!("round {round}: {kind:#x}")),
                }
            }
            seen.sort();
            let mut there: Vec<String> = crate::fs::abi_readdir(Id::ROOT, dir)
                .map_err(fs_error)?
                .into_iter()
                .map(|entry| entry.name)
                .collect();
            there.sort();
            check!(seen == there, "round {round}: {seen:?}, not {there:?}");
        }
        close(fd);
        Ok(())
    })
}

/// Watchers made and dropped with marks and events on them leave nothing.
pub fn watchers() -> Result<(), String> {
    const ROUNDS: usize = 3_000;
    on_both(|dir| {
        for sub in 0..8 {
            mkdir(&format!("{dir}/{sub}"))?;
        }
        let mut settled = 0;
        for round in 0..ROUNDS {
            let fds = [watcher()?, watcher()?];
            for (index, fd) in fds.into_iter().enumerate() {
                for sub in 0..8 {
                    mark(fd, &format!("{dir}/{sub}"), CREATE | DELETE)?;
                }
                let path = format!("{dir}/{}/file", (round + index) % 8);
                put(&path, b"")?;
                unlink(&path)?;
            }
            check!(told(fds[0])?.len() == 4, "round {round}: other events");
            for fd in fds {
                close(fd);
            }
            if round == ROUNDS / 2 {
                settled = crate::mem::heap_stats().used;
            }
        }
        let used = crate::mem::heap_stats().used;
        check!(used <= settled + 64 * 1024, "the heap: {settled} -> {used}");
        Ok(())
    })
}

pub fn through_messenger() -> Result<(), String> {
    const ROUNDS: u32 = 3_000;
    on_both(|dir| {
        with_client(|client| {
            let path = format!("{dir}/file");
            for round in 0..ROUNDS {
                let fd = client.open().map_err(say)?;
                let watch = client.add(fd, dir, CREATE | DELETE, true).map_err(say)?;
                put(&path, b"")?;
                unlink(&path)?;
                let got = client.read(fd, 0).map_err(say)?;
                check!(
                    got.len() == 2 && got.iter().all(|change| change.watch == watch),
                    "round {round}: {got:?}"
                );
                client.close(fd).map_err(say)?;
            }
            Ok(())
        })
    })
}
