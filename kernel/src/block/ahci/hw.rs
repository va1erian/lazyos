//! The machine side of `libs/ahci`'s `Platform` seam: ABAR registers,
//! physical memory and a bring-up clock.

use ahci::Platform;

/// The machine side of `libs/ahci`'s seam for one controller.
#[derive(Clone, Copy)]
pub(super) struct Hw {
    /// Kernel virtual address of ABAR.
    pub(super) regs: u64,
    /// Bytes of ABAR mapped at `regs`.
    pub(super) mapped: u64,
}

impl Platform for Hw {
    fn read32(&self, offset: usize) -> u32 {
        if offset as u64 + 4 > self.mapped {
            return u32::MAX;
        }
        // SAFETY: `regs` maps `mapped` bytes of this controller's ABAR
        // uncached, and the offset was just bounds-checked.
        unsafe { ((self.regs + offset as u64) as *const u32).read_volatile() }
    }

    fn write32(&self, offset: usize, value: u32) {
        if offset as u64 + 4 > self.mapped {
            return;
        }
        // SAFETY: as in `read32`; the library writes only HBA and port
        // registers of this controller.
        unsafe { ((self.regs + offset as u64) as *mut u32).write_volatile(value) }
    }

    fn read_mem(&self, phys: u64, buf: &mut [u8]) {
        let src = crate::mem::phys_view(crate::mem::PhysAddr::new(phys), buf.len());
        for (index, byte) in buf.iter_mut().enumerate() {
            // SAFETY: the library reads only the command list, command
            // table and IDENTIFY pages this driver handed it, all RAM in the
            // physical map; the HBA may write them concurrently, hence
            // volatile.
            *byte = unsafe { src.add(index).read_volatile() };
        }
    }

    fn write_mem(&self, phys: u64, data: &[u8]) {
        let dst = crate::mem::phys_view(crate::mem::PhysAddr::new(phys), data.len());
        for (index, &byte) in data.iter().enumerate() {
            // SAFETY: as in `read_mem`: one of this port's own pages.
            unsafe { dst.add(index).write_volatile(byte) };
        }
    }

    fn now_ns(&self) -> u64 {
        // Bring-up runs with interrupts off, where the tick-anchored
        // monotonic clock stands still: read the cycle counter directly.
        crate::arch::time::cycles_to_ns(crate::arch::time::cycles())
            .unwrap_or_else(crate::arch::time::monotonic_ns)
    }

    fn relax(&self) {
        core::hint::spin_loop();
    }
}
