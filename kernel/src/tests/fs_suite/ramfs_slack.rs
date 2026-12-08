//! Slack an append left (`ramfs/slack.rs`) never makes a growth fail that
//! the files' lengths allow: a cap's refusal gives back the slack that cap
//! counts (the owner's files for the owner's cap, every file for the
//! filesystem's), never another owner's for an owner's cap, and the charges
//! stay exact throughout.

use super::*;
use crate::fs::ramfs::Usage;
use crate::fs::vfs::Filesystem;
use alloc::collections::BTreeMap;

/// Each non-root owner's share; the filesystem holds two.
const SHARE: usize = 100_000;

fn owner(uid: u32) -> Id {
    Id::new(uid, uid)
}

/// File `name` of `who`, `len` bytes of `fill`, then one appended byte:
/// it holds about twice its length.
fn with_slack(ram: &RamFs, name: &str, who: Id, len: usize, fill: u8) -> Result<(), String> {
    ram.create(name, 0o644, who).map_err(fs_error)?;
    ram.write(name, 0, &alloc::vec![fill; len])
        .map_err(fs_error)?;
    ram.write(name, len as u64, &[fill]).map_err(fs_error)?;
    Ok(())
}

/// The owners' charges add up to the tree's.
fn consistent(ram: &RamFs, uids: &[u32]) -> Result<(), String> {
    let owned: usize = uids.iter().map(|&uid| ram.usage_of(uid).bytes).sum();
    check!(
        owned == ram.usage().0,
        "owners hold {owned}, the tree {}",
        ram.usage().0
    );
    Ok(())
}

/// An owner's write that fits its share only once its own other file gives
/// its slack back succeeds, and the charges match the lengths afterwards.
pub fn ramfs_slack_trimmed_for_owner_cap() -> Result<(), String> {
    let ram = RamFs::with_limits(2 * SHARE, 64);
    let user = owner(1001);
    with_slack(&ram, "a", user, 40_000, 1)?;
    let held = ram.usage_of(1001).bytes;
    check!(held >= 80_000, "the append left no slack ({held})");
    ram.create("b", 0o644, user).map_err(fs_error)?;
    ram.write("b", 0, &alloc::vec![2u8; 50_000])
        .map_err(|e| format!("a write the lengths allow: {}", fs_error(e)))?;
    check!(
        ram.usage_of(1001).bytes == 40_001 + 50_000,
        "charged {:?}",
        ram.usage_of(1001)
    );
    consistent(&ram, &[1001])?;
    let mut tail = [0u8; 2];
    ram.read("a", 39_999, &mut tail).map_err(fs_error)?;
    check!(tail == [1, 1], "the trimmed file changed");
    Ok(())
}

/// An owner at its share is refused without touching another owner's
/// slack; root, bound only by the filesystem cap, gets room from it.
pub fn ramfs_slack_owner_cap_spares_others() -> Result<(), String> {
    let ram = RamFs::with_limits(2 * SHARE, 64);
    with_slack(&ram, "v", owner(1002), 40_000, 3)?;
    let theirs = ram.usage_of(1002);
    ram.create("u", 0o644, owner(1001)).map_err(fs_error)?;
    ram.write("u", 0, &alloc::vec![4u8; SHARE])
        .map_err(fs_error)?;
    check!(
        ram.write("u", SHARE as u64, b"x") == Err(FsError::NoSpace),
        "a write past the share succeeded"
    );
    check!(
        ram.usage_of(1002) == theirs,
        "an owner-cap refusal trimmed another owner: {:?} -> {:?}",
        theirs,
        ram.usage_of(1002)
    );
    // The filesystem cap: root's growth takes the other owner's slack.
    ram.unlink("u").map_err(fs_error)?;
    ram.create("r", 0o644, Id::ROOT).map_err(fs_error)?;
    ram.write("r", 0, &alloc::vec![5u8; 150_000])
        .map_err(|e| format!("root within the cap by length: {}", fs_error(e)))?;
    check!(
        ram.usage_of(1002).bytes == 40_001,
        "the filesystem cap left {:?}",
        ram.usage_of(1002)
    );
    consistent(&ram, &[0, 1002])
}

/// The soak's filesystem cap: under the two owners' shares together, so
/// the filesystem's cap binds (and trims every owner's files) as well as
/// each owner's.
const SOAK_CAP: usize = 3 * SHARE / 2;

/// Soak: two owners append to, truncate and remove a few files each. A
/// refused growth is one the lengths alone would refuse; the charges add up
/// to the tree and stay within the caps every round; the filesystem cap's
/// trim of the other owner's files happens; removal empties it.
pub fn ramfs_slack_soak() -> Result<(), String> {
    let ram = RamFs::with_limits(SOAK_CAP, 64);
    ram.set_user_limits(SHARE, 64);
    let uids = [1001u32, 1002];
    // Writes during which the other owner's charge fell: only the
    // filesystem cap's trim takes another owner's slack.
    let mut cross_trims = 0u32;
    let mut lens: BTreeMap<String, (u32, usize)> = BTreeMap::new();
    let mut rng = 0x5DEE_CE66_Du64;
    let mut next = move |bound: u64| {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng % bound
    };
    for round in 0..3_000u32 {
        let uid = uids[next(2) as usize];
        let name = format!("f{uid}-{}", next(3));
        let len = lens.get(&name).map_or(0, |&(_, len)| len);
        match next(8) {
            0 if len > 0 => {
                let keep = next(len as u64) as usize;
                ram.truncate(&name, keep as u64).map_err(fs_error)?;
                lens.insert(name, (uid, keep));
            }
            1 if len > 0 => {
                ram.unlink(&name).map_err(fs_error)?;
                lens.remove(&name);
            }
            _ => {
                if len == 0 && !lens.contains_key(&name) {
                    ram.create(&name, 0o644, owner(uid)).map_err(fs_error)?;
                    lens.insert(name.clone(), (uid, 0));
                }
                let more = 1 + next(9_000) as usize;
                let mine: usize = lens.values().filter(|e| e.0 == uid).map(|e| e.1).sum();
                let all: usize = lens.values().map(|e| e.1).sum();
                let other = uids[usize::from(uid == uids[0])];
                let theirs = ram.usage_of(other).bytes;
                match ram.write(&name, len as u64, &alloc::vec![round as u8; more]) {
                    Ok(_) => {
                        lens.insert(name, (uid, len + more));
                    }
                    Err(FsError::NoSpace) => check!(
                        mine + more > SHARE || all + more > SOAK_CAP,
                        "round {round}: {more} more refused at lengths {mine}/{all}"
                    ),
                    Err(error) => return Err(fs_error(error)),
                }
                if ram.usage_of(other).bytes < theirs {
                    cross_trims += 1;
                }
            }
        }
        consistent(&ram, &uids).map_err(|e| format!("round {round}: {e}"))?;
        check!(
            ram.usage().0 <= SOAK_CAP,
            "round {round}: the tree holds {:?}",
            ram.usage()
        );
        for uid in uids {
            check!(
                ram.usage_of(uid).bytes <= SHARE,
                "round {round}: uid {uid} holds {:?}",
                ram.usage_of(uid)
            );
        }
    }
    check!(cross_trims > 0, "the filesystem cap never trimmed");
    for name in lens.keys() {
        ram.unlink(name).map_err(fs_error)?;
    }
    for uid in uids {
        check!(
            ram.usage_of(uid) == Usage::default(),
            "uid {uid} kept {:?}",
            ram.usage_of(uid)
        );
    }
    check!(ram.usage() == (0, 1), "the tree kept {:?}", ram.usage());
    Ok(())
}
