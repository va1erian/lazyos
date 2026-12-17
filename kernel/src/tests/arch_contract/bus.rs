//! S11, PCI configuration access (`platform::bus`): a function's identity
//! dword reads back what enumeration saw, reads past the 4 KiB space are
//! all ones and writes there change nothing, and the extended space is all
//! ones on a machine that cannot reach it.

use crate::dev::pci::{self, Address, Function};
use crate::platform::bus;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

fn functions() -> Vec<Function> {
    let mut found = Vec::new();
    pci::for_each(|function| found.push(function));
    found
}

fn identity(function: &Function) -> u32 {
    u32::from(function.vendor) | (u32::from(function.id) << 16)
}

/// Every enumerated function's dword 0 is its vendor and device id, and a
/// read at the end of the space or past it is all ones.
pub fn identity_reads_back() -> Result<(), String> {
    let found = functions();
    check!(!found.is_empty(), "no PCI function enumerated");
    for function in &found {
        let address = function.address;
        let read = bus::cfg_read(address, 0);
        check!(read == identity(function), "{address:?}: dword 0 {read:#x}");
        for offset in [bus::SPACE, bus::SPACE + 4, u16::MAX] {
            let past = bus::cfg_read(address, offset);
            check!(past == u32::MAX, "{address:?}+{offset:#x} reads {past:#x}");
        }
    }
    Ok(())
}

/// A write past the space is dropped: the identity still reads back.
pub fn write_past_space_is_dropped() -> Result<(), String> {
    let found = functions();
    let function = found.first().ok_or("no PCI function enumerated")?;
    bus::cfg_write(function.address, bus::SPACE, 0);
    bus::cfg_write(function.address, u16::MAX & !3, 0);
    let read = bus::cfg_read(function.address, 0);
    check!(read == identity(function), "dword 0 now {read:#x}");
    Ok(())
}

/// With no extended space every function's 0x100 reads all ones; with one,
/// an empty slot's extended space reads all ones as its standard space does.
pub fn extended_space() -> Result<(), String> {
    if !bus::extended() {
        for function in functions() {
            let read = bus::cfg_read(function.address, 0x100);
            check!(
                read == u32::MAX,
                "{:?}+0x100 reads {read:#x}",
                function.address
            );
        }
        crate::trace::test!("arch_bus_extended_space:INFO:no extended space");
        return Ok(());
    }
    let empty = (0..32u8)
        .map(|device| Address {
            bus: 0,
            device,
            function: 0,
        })
        .find(|&address| bus::cfg_read(address, 0) == u32::MAX);
    if let Some(address) = empty {
        let read = bus::cfg_read(address, 0x100);
        check!(read == u32::MAX, "empty {address:?}+0x100 reads {read:#x}");
    }
    crate::trace::test!("arch_bus_extended_space:INFO:extended space present");
    Ok(())
}

/// 100,000 identity reads of every function in turn, standard and (where
/// reachable) extended, never change.
pub fn soak() -> Result<(), String> {
    let found = functions();
    check!(!found.is_empty(), "no PCI function enumerated");
    let extended: Vec<u32> = found
        .iter()
        .map(|f| bus::cfg_read(f.address, 0x100))
        .collect();
    for round in 0..100_000usize {
        let index = round % found.len();
        let function = &found[index];
        let read = bus::cfg_read(function.address, 0);
        check!(read == identity(function), "round {round}: {read:#x}");
        if round % 16 == 0 {
            let again = bus::cfg_read(function.address, 0x100);
            check!(again == extended[index], "round {round}: 0x100 {again:#x}");
        }
        if round % 4096 == 0 {
            crate::latency::window::poll_point();
        }
    }
    Ok(())
}
