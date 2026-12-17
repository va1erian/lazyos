//! The PC's two configuration mechanisms agree: where the ACPI MCFG names
//! an ECAM window, every present function's first 256 bytes read the same
//! through it as through mechanism 1 (`platform::bus` uses ECAM only past
//! them, so this is what makes the extended space trustworthy).

use crate::dev::pci::{self, Address};
use crate::platform::bus::{ecam, mech1};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

fn functions() -> Vec<Address> {
    let mut found = Vec::new();
    pci::for_each(|function| found.push(function.address));
    found
}

/// The dword through mechanism 1, ECAM and mechanism 1 again: a register
/// that changes on its own (a status bit) changes between the two
/// mechanism-1 reads, so only a stable mismatch is a disagreement.
fn disagrees(address: Address, offset: u8) -> Option<(u32, u32)> {
    let before = mech1::read(address, offset);
    let through = ecam::read(address, u16::from(offset));
    let after = mech1::read(address, offset);
    (before == after && through != before).then_some((before, through))
}

/// Every present function, every dword of the first 256 bytes.
pub fn ecam_matches_mechanism_1() -> Result<(), String> {
    if !ecam::present() {
        crate::trace::test!("pci_ecam_matches_mechanism_1:INFO:no MCFG; skipped");
        return Ok(());
    }
    let found = functions();
    check!(!found.is_empty(), "no PCI function enumerated");
    for &address in &found {
        for offset in (0..=252u8).step_by(4) {
            if let Some((mech1, ecam)) = disagrees(address, offset) {
                return Err(format!(
                    "{address:?}+{offset:#x}: mech1 {mech1:#x} ecam {ecam:#x}"
                ));
            }
        }
    }
    let dwords = found.len() * 64;
    crate::trace::test!(
        "pci_ecam_matches_mechanism_1:INFO:compared functions={} dwords={dwords}",
        found.len()
    );
    Ok(())
}

/// 200 passes of the identity and header dwords of every function through
/// both mechanisms.
pub fn ecam_soak() -> Result<(), String> {
    if !ecam::present() {
        crate::trace::test!("pci_ecam_soak:INFO:no MCFG; skipped");
        return Ok(());
    }
    let found = functions();
    for pass in 0..200 {
        for &address in &found {
            for offset in [0x00u8, 0x08, 0x0C, 0x2C] {
                if let Some((mech1, ecam)) = disagrees(address, offset) {
                    return Err(format!(
                        "pass {pass}: {address:?}+{offset:#x}: mech1 {mech1:#x} ecam {ecam:#x}"
                    ));
                }
            }
        }
        crate::latency::window::poll_point();
    }
    crate::trace::test!("pci_ecam_soak:INFO:passes=200 functions={}", found.len());
    Ok(())
}
