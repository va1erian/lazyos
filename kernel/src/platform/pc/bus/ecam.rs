//! The PCI Express enhanced configuration access mechanism: each function's
//! 4 KiB of configuration space is memory at a fixed place in the window
//! the ACPI MCFG names for its segment (only segment 0 is enumerated). Used
//! for the extended space only (offsets 0x100..0x1000); the first 256 bytes
//! stay on mechanism 1, so the boot's device accesses are what they were.
//!
//! A bus's 1 MiB is mapped uncached through `mem::mmio::map_kernel` the
//! first time one of its functions is reached, and stays mapped: the full
//! window is 256 MiB, a quarter of the kernel MMIO window, and a PC uses a
//! handful of buses. A bus the mapping refuses (RAM overlap, beyond the
//! physical address width) reads all ones, like a machine without MCFG.

use core::sync::atomic::{AtomicU64, Ordering};

use crate::dev::pci::Address;

/// Per bus: [`UNMAPPED`], [`MAPPING`], [`ABSENT`], or the kernel virtual
/// address of its 1 MiB.
static BUSES: [AtomicU64; 256] = [const { AtomicU64::new(UNMAPPED) }; 256];
const UNMAPPED: u64 = 0;
const MAPPING: u64 = 1;
const ABSENT: u64 = 2;

/// Bytes of one bus's configuration space.
const BUS_SPAN: u64 = ::acpi::mcfg::BUS_SPAN;

/// Whether the MCFG names a window for segment 0, bus 0.
pub fn present() -> bool {
    window(0).is_some()
}

/// The physical address of `bus`'s configuration space, from the MCFG.
pub fn window(bus: u8) -> Option<u64> {
    let mcfg = super::super::acpi_tables::platform()?.mcfg.as_ref().ok()?;
    mcfg.segment0(bus)?.bus_base(bus)
}

/// The kernel virtual address of `bus`'s 1 MiB, mapping it on first use;
/// `None` without a usable window. A caller that finds another CPU mapping
/// the bus waits for it (the mapping is short and never sleeps). Never call
/// it from an interrupt, NMI or fault handler: one that lands on the CPU
/// doing the mapping would wait for itself.
fn bus_va(bus: u8) -> Option<u64> {
    let slot = &BUSES[usize::from(bus)];
    loop {
        match slot.load(Ordering::Acquire) {
            ABSENT => return None,
            MAPPING => core::hint::spin_loop(),
            UNMAPPED => {
                if slot
                    .compare_exchange(UNMAPPED, MAPPING, Ordering::Acquire, Ordering::Acquire)
                    .is_ok()
                {
                    let va = window(bus)
                        .and_then(|phys| crate::mem::mmio::map_kernel(phys, BUS_SPAN).ok());
                    slot.store(va.unwrap_or(ABSENT), Ordering::Release);
                    return va;
                }
            }
            va => return Some(va),
        }
    }
}

/// The dword of `address`'s configuration space at `offset`, or `None` when
/// it cannot be reached: no window, a device or function number out of
/// range, or an offset past the 4 KiB space.
fn register(address: Address, offset: u16) -> Option<*mut u32> {
    if address.device >= 32 || address.function >= 8 || offset >= super::SPACE {
        return None;
    }
    let at = (u64::from(address.device) << 15)
        | (u64::from(address.function) << 12)
        | u64::from(offset & 0xFFC);
    Some((bus_va(address.bus)? + at) as *mut u32)
}

/// Read the dword at `offset`; all ones when it cannot be reached.
#[inline(never)]
pub fn read(address: Address, offset: u16) -> u32 {
    match register(address, offset) {
        // SAFETY: `register` points at an aligned dword inside the bus's
        // uncached ECAM mapping, which is never unmapped; a configuration
        // read has no memory-safety effect on the kernel.
        Some(at) => unsafe { at.read_volatile() },
        None => u32::MAX,
    }
}

/// Write the dword at `offset`; dropped when it cannot be reached.
#[inline(never)]
pub fn write(address: Address, offset: u16, value: u32) {
    if let Some(at) = register(address, offset) {
        // SAFETY: as `read`; the caller owns the meaning of the write.
        unsafe { at.write_volatile(value) }
    }
}
