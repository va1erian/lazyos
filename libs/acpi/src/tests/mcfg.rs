//! The MCFG: QEMU's q35 tables have one, the i440FX (`pc`) tables none, and
//! a hostile table costs only the ECAM windows.

use std::vec::Vec;

use super::discover;
use super::golden::*;
use crate::fuzz::Image;
use crate::mcfg::{Segment, BUS_SPAN, MAX_SEGMENTS};
use crate::Error;

fn with_mcfg(entries: &[(u64, u16, u8, u8)]) -> Image {
    let mut image = synthetic_modern();
    *image.table_mut(b"MCFG").expect("MCFG") = mcfg(entries);
    image
}

#[test]
fn q35_has_an_ecam_window_and_pc_has_none() {
    for (name, image) in all() {
        let platform = discover(&image);
        if name.starts_with("q35") {
            let mcfg = platform.mcfg.expect(name);
            assert_eq!(mcfg.bad_entries, 0, "{name}");
            let segment = mcfg.segment0(0).expect(name);
            assert_eq!(segment.start_bus, 0, "{name}");
            assert!(
                segment.base.is_multiple_of(BUS_SPAN) && segment.base >= 1 << 31,
                "{name}"
            );
            assert_eq!(segment.bus_base(1), Some(segment.base + BUS_SPAN), "{name}");
        } else {
            assert_eq!(platform.mcfg, Err(Error::NotFound), "{name}");
        }
    }
}

#[test]
fn the_synthetic_mcfg_decodes() {
    let mcfg = discover(&synthetic_modern()).mcfg.expect("MCFG");
    let expected = Segment {
        base: ECAM,
        segment: 0,
        start_bus: 0,
        end_bus: 63,
    };
    assert_eq!(mcfg.segments.as_slice(), &[expected]);
    assert_eq!(
        mcfg.segment0(63).map(|s| s.bus_base(63)),
        Some(Some(ECAM + 63 * BUS_SPAN))
    );
    assert_eq!(mcfg.segment0(64), None);
}

#[test]
fn an_entry_that_starts_late_still_counts_from_bus_zero() {
    let mcfg = discover(&with_mcfg(&[(ECAM, 0, 8, 15)]))
        .mcfg
        .expect("MCFG");
    let segment = mcfg.segment0(8).expect("bus 8");
    assert_eq!(segment.bus_base(8), Some(ECAM + 8 * BUS_SPAN));
    assert_eq!(segment.bus_base(7), None);
}

#[test]
fn only_segment_zero_is_looked_up() {
    let mcfg = discover(&with_mcfg(&[(ECAM, 1, 0, 255)]))
        .mcfg
        .expect("MCFG");
    assert_eq!(mcfg.segments.len(), 1);
    assert_eq!(mcfg.segment0(0), None);
}

#[test]
fn bad_entries_are_skipped_not_fatal() {
    let wraps = !(BUS_SPAN - 1);
    let entries = [
        (ECAM + 4096, 0, 0, 0), // unaligned
        (0, 0, 0, 0),           // no address
        (ECAM, 0, 9, 8),        // reversed
        (wraps, 0, 0, 255),     // wraps
        (ECAM, 0, 0, 255),      // good
    ];
    let mcfg = discover(&with_mcfg(&entries)).mcfg.expect("MCFG");
    assert_eq!(mcfg.bad_entries, 4);
    assert_eq!(mcfg.segments.len(), 1);
    assert!(mcfg.segment0(255).is_some());
}

#[test]
fn too_many_entries_are_dropped_not_stored() {
    let entries: Vec<_> = (0..MAX_SEGMENTS as u16 + 3)
        .map(|s| (ECAM, s, 0, 0))
        .collect();
    let mcfg = discover(&with_mcfg(&entries)).mcfg.expect("MCFG");
    assert_eq!(mcfg.segments.len(), MAX_SEGMENTS);
    assert_eq!(mcfg.segments.dropped(), 3);
}

#[test]
fn a_ragged_length_or_bad_checksum_costs_only_the_mcfg() {
    let mut image = synthetic_modern();
    let table = image.table_mut(b"MCFG").expect("MCFG");
    table.push(0);
    let length = table.len() as u32;
    table[4..8].copy_from_slice(&length.to_le_bytes());
    image.seal();
    let platform = discover(&image);
    assert_eq!(platform.mcfg, Err(Error::BadLength));
    assert!(platform.fadt.is_ok() && platform.madt.is_ok() && platform.hpet.is_ok());

    let mut image = synthetic_modern();
    image.table_mut(b"MCFG").expect("MCFG")[44] ^= 1;
    let platform = discover(&image);
    assert_eq!(platform.mcfg, Err(Error::BadChecksum));
    assert!(platform.fadt.is_ok());
}
