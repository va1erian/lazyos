//! Soaks: attributes changed, files with them made and deleted, and messages,
//! in numbers, which must give back every block, inode, byte and transaction.

use super::*;
use crate::ipc::channels;
use crate::tests::vfs_client::{code, with_services};
use messenger_generated::os_lazy_vfs_v1 as wire;

const CHANGES: usize = 6000;
const FILES: usize = 500;
const CALLS: usize = 2000;

fn usage() -> Result<((u64, u64), (u64, u64)), String> {
    Ok((free_space()?, tmp_usage()?))
}

/// The value change `round` gives.
fn value(round: usize) -> Vec<u8> {
    vec![round as u8; round * 7 % 160]
}

/// A few attributes set, replaced and removed over and over, against a model.
pub fn changes() -> Result<(), String> {
    let data = Data::new(0)?;
    let before = usage()?;
    for base in BASES {
        let path = format!("{base}/f");
        put(&path, b"")?;
        let mut model: [Option<Vec<u8>>; 5] = Default::default();
        for round in 0..CHANGES / 2 {
            let which = round * round % 7 % 5;
            let name = format!("user.attribute{which}");
            if round % 3 == 2 {
                let want = match model[which].take() {
                    Some(_) => 0,
                    None => errno(ENODATA),
                };
                let got = remove(&path, &name);
                check!(got == want, "{base} {round}: remove gave {got:#x}");
            } else {
                give(&path, &name, &value(round))?;
                model[which] = Some(value(round));
            }
            if round % 50 == 0 {
                for (which, want) in model.iter().enumerate() {
                    let got = get(&path, &format!("user.attribute{which}")).ok();
                    check!(got == *want, "{base} {round}: {which}: {got:?}");
                }
            }
        }
        unlink(&path)?;
    }
    check!(usage()? == before, "{before:?} -> {:?}", usage()?);
    data.check_clean()
}

/// Files with attributes, some deleted while open.
pub fn files() -> Result<(), String> {
    let data = Data::new(0)?;
    let before = usage()?;
    for round in 0..FILES {
        for base in BASES {
            let path = format!("{base}/f{}", round % 9);
            put(&path, &value(round))?;
            give(&path, "user.k", &value(round))?;
            let fd = open(&path, O_RDONLY);
            unlink(&path)?;
            if round % 2 == 0 {
                let got = set_on(&On::Fd(fd), "user.late", b"v", 0);
                check!(got == 0, "{base} {round}: {got:#x}");
            }
            close(fd);
        }
    }
    check!(usage()? == before, "{before:?} -> {:?}", usage()?);
    data.check_clean()
}

pub fn service() -> Result<(), String> {
    let data = Data::new(0)?;
    let before = usage()?;
    with_services(|client| {
        for base in BASES {
            put(&format!("{base}/f"), b"")?;
        }
        for round in 0..CALLS {
            let path = format!("{}/f", BASES[round % 2]);
            let name = format!("user.{}", round % 11);
            let sent = value(round / 3);
            let any = wire::ATTRIBUTE_MODE_ANY;
            let got = code(client.set_attribute(&path, &name, &sent, any, true));
            check!(got == 0, "{round}: set gave {got}");
            let got = client.get_attribute(&path, &name, false, 0);
            check!(got.is_ok_and(|got| got.value == sent), "{round}: get");
            if round % 4 > 1 {
                check!(
                    code(client.remove_attribute(&path, &name, false)) == 0,
                    "{round}: remove"
                );
            }
        }
        for base in BASES {
            unlink(&format!("{base}/f"))?;
        }
        check!(
            channels::harness::live_transactions() == 0,
            "{} transactions left",
            channels::harness::live_transactions()
        );
        Ok(())
    })?;
    check!(usage()? == before, "{before:?} -> {:?}", usage()?);
    data.check_clean()
}
