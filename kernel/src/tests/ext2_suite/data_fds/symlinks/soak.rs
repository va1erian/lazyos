//! Soaks: many links made, followed, renamed over and removed, a path swapped
//! between a file and a link while it is used, and many Messenger calls, must
//! give back every block, inode, node, descriptor and transaction.

use super::*;
use crate::fs::vfs::Last;
use crate::ipc::channels;
use crate::tests::vfs_client::{code, with_services};

const ROUNDS: usize = 150;
const SWAPS: usize = 400;
const CALLS: usize = 2000;

/// Nothing lost on either filesystem since `before`.
fn check_space(before: &((u64, u64), (u64, u64))) -> Result<(), String> {
    let now = (free_space()?, tmp_usage()?);
    check!(now == *before, "space leaked: {before:?} -> {now:?}");
    Ok(())
}

pub fn cycles() -> Result<(), String> {
    let data = Data::new(0)?;
    let before = (free_space()?, tmp_usage()?);
    for round in 0..ROUNDS {
        for base in BASES {
            let at = |name: &str| format!("{base}/{name}");
            // Fast, slow and block-filling targets take turns.
            let pad = "./".repeat([0, 40, 505][round % 3]);
            let target = format!("{pad}f{round}");
            make(&target, &at("l"))?;
            put(&at("l"), target.as_bytes())?;
            check!(readlink(&at("l")).as_ref() == Ok(&target), "{round}: read");
            check!(slurp(&at("l"))? == target.as_bytes(), "{round}: through");
            make("other", &at("m"))?;
            check!(two(SYS_RENAME, &at("m"), &at("l")) == 0, "{round}: over");
            check!(readlink(&at("l")).as_deref() == Ok("other"), "{round}");
            check!(two(SYS_LINK, &at("l"), &at("n")) == 0, "{round}: link");
            unlink(&at("l"))?;
            unlink(&at("n"))?;
            unlink(&at(&format!("f{round}")))?;
        }
    }
    check_space(&before)?;
    data.check_clean()
}

/// Between resolving and using, the name turns into a link on every other
/// round: a use either reaches the file or fails, and never the decoy.
pub fn swaps() -> Result<(), String> {
    let data = Data::new(0)?;
    let before = (free_space()?, tmp_usage()?);
    for base in BASES {
        let at = |name: &str| format!("{base}/{name}");
        put(&at("decoy"), b"decoy")?;
        for round in 0..SWAPS {
            put(&at("f"), b"mine")?;
            let path = crate::fs::abi_follow(Id::ROOT, "/", &at("f"), Last::Follow);
            let path = path.map_err(fs_error)?;
            let swapped = round % 2 == 1;
            if swapped {
                make("decoy", &at("next"))?;
                check!(two(SYS_RENAME, &at("next"), &at("f")) == 0, "swap");
            }
            let got = crate::fs::abi_read(Id::ROOT, &path);
            check!(
                got.is_err() == swapped && got != Ok(b"decoy".to_vec()),
                "{base}, round {round}: {got:?}"
            );
            unlink(&at("f"))?;
        }
        unlink(&at("decoy"))?;
    }
    check_space(&before)?;
    data.check_clean()
}

pub fn service() -> Result<(), String> {
    let data = Data::new(0)?;
    let before = (free_space()?, tmp_usage()?);
    with_services(|client| {
        for round in 0..CALLS {
            let path = format!("{}/l{}", BASES[round % 2], round % 7);
            check!(code(client.symlink("t", &path)) == 0, "{round}: make");
            check!(code(client.symlink("t", &path)) == EEXIST, "{round}: again");
            check!(client.read_link(&path).as_deref() == Ok("t"), "{round}");
            check!(code(client.real_path(&path)) == ENOENT, "{round}: real");
            unlink(&path)?;
        }
        check!(
            channels::harness::live_transactions() == 0,
            "{} transactions left",
            channels::harness::live_transactions()
        );
        Ok(())
    })?;
    check_space(&before)?;
    data.check_clean()
}
