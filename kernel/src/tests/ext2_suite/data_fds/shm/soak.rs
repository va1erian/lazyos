//! Many generations of objects: nothing stays behind, neither frames nor the
//! owner's share.

use super::service::{say, with_client};
use super::*;
use crate::ipc::kernel_services::shm::TRANSFER_MAX;

const ROUNDS: u32 = 300;

/// Create, map in two spaces, share, unlink while mapped, let go.
pub fn objects_come_and_go() -> Result<(), String> {
    let data = Data::new(0)?;
    credentials::set(task::current(), USER);
    let mut settled = 0;
    for round in 0..ROUNDS {
        let name = format!("soak{}", round % 7);
        let fd = object(&name, 3)?;
        let (one, two) = (Space::new()?, Space::new()?);
        map_in(&one, fd, 3)?;
        map_in(&two, fd, 3)?;
        let said = round.to_le_bytes();
        let page = u64::from(round % 3) * PAGE_SIZE;
        one.store(BASE + page, &said)?;
        check!(two.load(BASE + page, 4)? == said, "round {round}");
        check!(shm_unlink(&name) == 0, "shm_unlink in round {round}");
        check!(close(fd) == 0, "close");
        check!(two.load(BASE + page, 4)? == said, "after the close");
        for space in [&one, &two] {
            space.enter();
            check!(munmap(BASE, 3 * PAGE_SIZE) == 0, "munmap");
        }
        drop((one, two));
        // The heap and the tables have their size after the first rounds.
        let free = mem::frame_stats().free;
        if round == 50 {
            settled = free;
        }
    }
    let free = mem::frame_stats().free;
    check!(
        free + 16 >= settled,
        "{} frames went missing",
        settled - free
    );
    check!(names(fhs::mount::SHM)? == [".", ".."], "a name stayed");
    data.check_clean()
}

/// Thousands of calls through the service, filling the owner's share and
/// giving it back each time.
pub fn service_soak() -> Result<(), String> {
    let data = Data::new(0)?;
    with_client(|client| {
        credentials::set(task::current(), USER);
        let piece = alloc::vec![0x5A; TRANSFER_MAX];
        let step = TRANSFER_MAX as u64;
        for round in 0..ROUNDS {
            client.create("s", 0o600).map_err(say)?;
            for part in 0..4 {
                let wrote = client.write("s", part * step, &piece).map_err(say)?;
                check!(wrote as usize == piece.len(), "round {round}: {wrote}");
            }
            let back = client.read("s", step, TRANSFER_MAX as u32).map_err(say)?;
            check!(back == piece, "round {round}: other bytes");
            client.resize("s", 1).map_err(say)?;
            check!(client.stat("s").map_err(say)?.size == 1, "size");
            client.remove("s").map_err(say)?;
        }
        credentials::set(task::current(), Cred::ROOT);
        Ok(())
    })?;
    data.check_clean()
}
