//! Hostile blobs: every truncation, every byte flipped, the header's lies,
//! names and strings out of their blocks, nesting past [`MAX_DEPTH`], and a
//! seeded fuzz through [`crate::fuzz::run`]. Nothing may panic, and what is
//! accepted keeps the promises [`crate::fuzz::exercise`] checks.

use std::vec;

use crate::build::{rk3399, Builder};
use crate::fuzz::{exercise, run, QEMU_VIRT};
use crate::{Error, Fdt, MAX_DEPTH};

/// Parse and, if accepted, query.
fn survive(blob: &[u8]) {
    if let Ok(fdt) = Fdt::new(blob) {
        exercise(&fdt, blob.len());
    }
}

#[test]
fn every_truncation_is_refused_or_harmless() {
    for blob in [QEMU_VIRT.to_vec(), rk3399()] {
        for len in 0..blob.len() {
            // The header's total size no longer fits: always refused.
            assert!(Fdt::new(&blob[..len]).is_err(), "accepted {len} bytes");
        }
    }
}

#[test]
fn every_byte_flipped_three_ways() {
    for blob in [QEMU_VIRT.to_vec(), rk3399()] {
        let mut copy = blob.clone();
        for at in 0..blob.len() {
            for mask in [0x01u8, 0x80, 0xff] {
                copy[at] ^= mask;
                survive(&copy);
                copy[at] = blob[at];
            }
        }
    }
}

fn set_word(blob: &mut [u8], index: usize, value: u32) {
    blob[index * 4..index * 4 + 4].copy_from_slice(&value.to_be_bytes());
}

#[test]
fn header_lies_are_refused() {
    let good = rk3399();
    let lie = |index: usize, value: u32| {
        let mut blob = good.clone();
        set_word(&mut blob, index, value);
        Fdt::new(&blob).err()
    };
    assert_eq!(lie(0, 0xfeed_d00d), Some(Error::BadMagic));
    assert_eq!(lie(1, good.len() as u32 + 1), Some(Error::Truncated));
    assert_eq!(lie(1, 8), Some(Error::Truncated));
    assert_eq!(lie(2, 0), Some(Error::BadLayout)); // structs over the header
    assert_eq!(lie(2, 0x41), Some(Error::BadLayout)); // misaligned
    assert_eq!(lie(2, u32::MAX), Some(Error::BadLayout));
    assert_eq!(lie(3, u32::MAX), Some(Error::BadLayout));
    assert_eq!(lie(4, 4), Some(Error::BadLayout)); // map inside the header
    assert_eq!(lie(5, 15), Some(Error::Version));
    assert_eq!(lie(6, 18), Some(Error::Version));
    assert_eq!(lie(8, u32::MAX), Some(Error::BadLayout));
    assert_eq!(lie(9, u32::MAX), Some(Error::BadLayout));
}

#[test]
fn an_unterminated_reservation_map_is_refused() {
    let mut blob = rk3399();
    // Move the map to the blob's last 16 aligned bytes and fill them: no
    // all-zero entry lies between the map's start and the blob's end.
    let map = (blob.len() - 16) & !7;
    set_word(&mut blob, 4, map as u32);
    blob[map..].fill(0xaa);
    assert_eq!(Fdt::new(&blob).err(), Some(Error::BadReservations));
}

#[test]
fn a_property_name_offset_past_the_strings_is_refused() {
    let mut tree = Builder::new();
    let mut blob = tree.begin("").cells("x", &[1]).end().finish();
    let structs = u32::from_be_bytes(blob[8..12].try_into().unwrap()) as usize;
    // Root BEGIN_NODE (4) + empty name padded (4), then PROP, len, nameoff.
    let nameoff = structs + 8 + 8;
    blob[nameoff..nameoff + 4].copy_from_slice(&0x7fff_ffffu32.to_be_bytes());
    assert!(matches!(Fdt::new(&blob), Err(Error::BadName(_))));
}

#[test]
fn a_property_longer_than_the_block_is_refused() {
    let mut tree = Builder::new();
    let mut blob = tree.begin("").cells("x", &[1]).end().finish();
    let structs = u32::from_be_bytes(blob[8..12].try_into().unwrap()) as usize;
    let len = structs + 8 + 4;
    for huge in [0xffff_fff0u32, 0x7fff_ffff, 64] {
        blob[len..len + 4].copy_from_slice(&huge.to_be_bytes());
        assert!(matches!(Fdt::new(&blob), Err(Error::BadToken(_))));
    }
}

#[test]
fn nesting_past_the_bound_is_refused() {
    let nest = |depth: usize| {
        let mut tree = Builder::new();
        tree.begin("");
        for _ in 0..depth {
            tree.begin("n");
        }
        for _ in 0..depth {
            tree.end();
        }
        tree.end().finish()
    };
    // The root is depth 0: MAX_DEPTH - 1 nested nodes reach MAX_DEPTH levels.
    assert!(Fdt::new(&nest(MAX_DEPTH - 1)).is_ok());
    assert_eq!(Fdt::new(&nest(MAX_DEPTH)).err(), Some(Error::TooDeep));
    assert_eq!(Fdt::new(&nest(10_000)).err(), Some(Error::TooDeep));
    let deep = nest(MAX_DEPTH - 1);
    let fdt = Fdt::new(&deep).unwrap();
    assert_eq!(fdt.nodes().count(), MAX_DEPTH);
    exercise(&fdt, deep.len());
}

#[test]
fn unbalanced_and_extra_roots_are_refused() {
    let missing_end = Builder::new().begin("").begin("a").end().finish();
    assert_eq!(Fdt::new(&missing_end).err(), Some(Error::BadRoot));
    let two_roots = Builder::new().begin("").end().begin("").end().finish();
    assert_eq!(Fdt::new(&two_roots).err(), Some(Error::BadRoot));
    let extra_end = Builder::new().begin("").end().end().finish();
    assert!(matches!(Fdt::new(&extra_end), Err(Error::BadToken(_))));
    let empty = Builder::new().finish();
    assert_eq!(Fdt::new(&empty).err(), Some(Error::BadRoot));
    let prop_at_top = Builder::new().cells("x", &[1]).begin("").end().finish();
    assert!(matches!(Fdt::new(&prop_at_top), Err(Error::BadToken(_))));
}

#[test]
fn bad_names_are_refused() {
    let mut blob = Builder::new().begin("ab").end().finish();
    let structs = u32::from_be_bytes(blob[8..12].try_into().unwrap()) as usize;
    // Invalid UTF-8 in the node name.
    blob[structs + 4] = 0xff;
    assert!(matches!(Fdt::new(&blob), Err(Error::BadName(_))));
}

#[test]
fn reg_with_odd_cells_is_none_not_garbage() {
    let blob = Builder::new()
        .begin("")
        .cells("#address-cells", &[3])
        .begin("pci")
        .cells("reg", &[1, 2, 3, 4])
        .end()
        .begin("short")
        .end()
        .end()
        .finish();
    let fdt = Fdt::new(&blob).unwrap();
    assert!(fdt.find_path("/pci").unwrap().reg().is_none());
    let ragged = Builder::new()
        .begin("")
        .begin("r")
        .cells("reg", &[0, 1, 2, 3, 4])
        .end()
        .end()
        .finish();
    let fdt = Fdt::new(&ragged).unwrap();
    // Two address cells and one size cell: 5 cells is not a whole entry.
    assert!(fdt.find_path("/r").unwrap().reg().is_none());
}

#[test]
fn wrapping_memory_is_left_out() {
    let blob = Builder::new()
        .begin("")
        .cells("#address-cells", &[2])
        .cells("#size-cells", &[2])
        .begin("memory@0")
        .strs("device_type", &["memory"])
        .cells("reg", &[0xffff_ffff, 0xffff_0000, 0, 0x10_0000, 0, 0, 0, 0])
        .end()
        .end()
        .finish();
    assert_eq!(Fdt::new(&blob).unwrap().memory().count(), 0);
}

#[test]
fn seeded_fuzz() {
    fuzzkit::for_seeds("fdt", |_seed, rng| {
        // Mostly real trees with one to four bytes changed: a random blob, or
        // a tree with hundreds of bytes changed, rarely gets past the header.
        let mode = *rng.pick(&[0u8, 1, 1, 2, 2, 2]);
        let len = if mode == 0 {
            rng.range(0, 600)
        } else {
            3 * rng.range(1, 4)
        };
        let mut data = vec![mode];
        data.extend(rng.bytes(len as usize));
        run(&data);
    });
}
