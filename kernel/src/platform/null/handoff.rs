//! S12, the boot hand-off, with no loader behind it: the types the kernel
//! takes from a loader, and an entry no loader calls, which keeps
//! `kernel_main` (and so the whole kernel) reachable for the checks.

use crate::boot_media::Media;
use crate::gfx::FrameBufferInfo;

/// The loader's entry: a loader would build the [`Handoff`] and call this.
#[no_mangle]
pub fn _start(handoff: Handoff) -> ! {
    crate::kernel_main(handoff)
}

/// Everything the kernel takes from the loader.
pub struct Handoff {
    /// The physical memory map.
    pub memory: MemoryMap,
    /// The screen the firmware set up, if any.
    pub framebuffer: Option<Framebuffer>,
    /// Where the firmware describes the machine.
    pub firmware: Firmware,
    /// Which firmware interface booted the machine.
    pub boot_media: Media,
    /// A boot volume the loader placed in memory.
    pub ramdisk: Option<Ramdisk>,
    /// Where all of physical memory is mapped in the kernel's address space.
    pub phys_offset: Option<u64>,
}

/// The firmware's framebuffer: its kernel virtual address and geometry.
pub struct Framebuffer {
    pub base: usize,
    pub info: FrameBufferInfo,
}

/// The firmware's description of the machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Firmware {
    /// No tables the kernel can read.
    None,
}

/// A loaded boot volume: `len` bytes at kernel virtual `addr`.
#[derive(Clone, Copy, Debug)]
pub struct Ramdisk {
    pub addr: u64,
    pub len: u64,
}

/// One range of the physical memory map.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    pub start: u64,
    pub end: u64,
    /// Free for the kernel to allocate.
    pub usable: bool,
}

/// The loader's memory map.
pub struct MemoryMap(&'static [Region]);

impl MemoryMap {
    /// The map's ranges.
    pub fn regions(&self) -> impl Iterator<Item = Region> + '_ {
        self.0.iter().copied()
    }
}

/// Take the firmware's description of the machine.
pub fn adopt_firmware(_firmware: Firmware) {}
