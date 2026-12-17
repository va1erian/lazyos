//! S12, the boot hand-off (docs/arch-abstraction-plan.md section 3.2): what
//! the machine's loader tells the kernel, in the kernel's own terms. The
//! kernel's entry is `kernel_main(Handoff)`; nothing outside this file
//! names the loader's types for it.
//!
//! On the PC the loader is `bootloader` 0.11 (BIOS or UEFI stage): this file
//! holds its configuration and its entry point, and turns its `BootInfo`
//! into a [`Handoff`] before the kernel runs a line. Building it only reads
//! the loader's structure (no serial, no `%gs`), so the kernel's first
//! steps are what they were.

use bootloader_api::config::{BootloaderConfig, Mapping};
use bootloader_api::info::{self, MemoryRegion, MemoryRegionKind, Optional};
use bootloader_api::{entry_point, BootInfo};

use crate::boot_media::Media;
use crate::gfx::{FrameBufferInfo, PixelFormat};
use crate::mem;

/// Request a full physical-memory mapping so the kernel can manage page tables,
/// and keep every bootloader mapping (kernel image, boot stack, boot info,
/// framebuffer, physical map) in the kernel half below the heap, so the whole
/// lower half below the shared-buffer window is user address space
/// (`mem::layout`).
const CONFIG: BootloaderConfig = {
    let mut config = BootloaderConfig::new_default();
    config.mappings.physical_memory = Some(Mapping::Dynamic);
    config.mappings.dynamic_range_start = Some(mem::BOOT_DYNAMIC_START);
    config.mappings.dynamic_range_end = Some(mem::BOOT_DYNAMIC_END);
    config
};

entry_point!(start, config = &CONFIG);

/// The loader's entry: translate its boot info, then run the kernel.
fn start(boot_info: &'static mut BootInfo) -> ! {
    crate::kernel_main(Handoff::from_loader(boot_info))
}

/// Everything the kernel takes from the loader.
pub struct Handoff {
    /// The physical memory map.
    pub memory: MemoryMap,
    /// The screen the firmware set up, if any.
    pub framebuffer: Option<Framebuffer>,
    /// Where the firmware describes the machine.
    pub firmware: Firmware,
    /// Which firmware interface booted the machine (`BOOT:MEDIA:<word>`).
    pub boot_media: Media,
    /// A boot volume the loader placed in memory (the USB stick's RAM root).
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
    /// ACPI tables, from the RSDP at this physical address.
    Acpi { rsdp: u64 },
    /// No tables the kernel can read.
    None,
}

/// A loaded boot volume: `len` bytes, already mapped at kernel virtual
/// `addr` by the loader.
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
    /// Free for the kernel to allocate (not the loader's, not firmware's).
    pub usable: bool,
}

/// The loader's memory map, read in place (it can have hundreds of entries
/// and the kernel has no heap yet).
pub struct MemoryMap(&'static [MemoryRegion]);

impl MemoryMap {
    /// A map over `regions`, for the suite's translation cases.
    #[cfg(lazyos_tests)]
    pub fn over(regions: &'static [MemoryRegion]) -> MemoryMap {
        MemoryMap(regions)
    }

    pub fn regions(&self) -> impl Iterator<Item = Region> + '_ {
        self.0.iter().map(|r| Region {
            start: r.start,
            end: r.end,
            usable: r.kind == MemoryRegionKind::Usable,
        })
    }
}

impl Handoff {
    fn from_loader(boot_info: &'static mut BootInfo) -> Handoff {
        let rsdp = boot_info.rsdp_addr.into_option();
        let framebuffer = match &mut boot_info.framebuffer {
            Optional::Some(framebuffer) => Some(Framebuffer {
                base: framebuffer.buffer_mut().as_mut_ptr() as usize,
                info: screen(framebuffer.info()),
            }),
            Optional::None => None,
        };
        let ramdisk = boot_info.ramdisk_addr.into_option().map(|addr| Ramdisk {
            addr,
            len: boot_info.ramdisk_len,
        });
        let regions: &'static [MemoryRegion] = &boot_info.memory_regions;
        Handoff {
            memory: MemoryMap(regions),
            framebuffer,
            firmware: rsdp.map_or(Firmware::None, |rsdp| Firmware::Acpi { rsdp }),
            boot_media: detect_media(regions),
            ramdisk,
            phys_offset: boot_info.physical_memory_offset.into_option(),
        }
    }
}

/// The loader's framebuffer description in the kernel's terms. A pixel
/// format added to the loader later is drawn as RGB, as an unknown one
/// always was.
pub fn screen(info: info::FrameBufferInfo) -> FrameBufferInfo {
    let pixel_format = match info.pixel_format {
        info::PixelFormat::Bgr => PixelFormat::Bgr,
        info::PixelFormat::U8 => PixelFormat::U8,
        info::PixelFormat::Unknown {
            red_position,
            green_position,
            blue_position,
        } => PixelFormat::Unknown {
            red_position,
            green_position,
            blue_position,
        },
        _ => PixelFormat::Rgb,
    };
    FrameBufferInfo {
        byte_len: info.byte_len,
        width: info.width,
        height: info.height,
        pixel_format,
        bytes_per_pixel: info.bytes_per_pixel,
        stride: info.stride,
    }
}

/// Take the firmware's description of the machine: on the PC, the ACPI
/// tables are walked from this RSDP the first time something asks
/// (`arch::init`'s tick selection).
pub fn adopt_firmware(firmware: Firmware) {
    let rsdp = match firmware {
        Firmware::Acpi { rsdp } => Some(rsdp),
        Firmware::None => None,
    };
    super::acpi_tables::set_rsdp(rsdp);
}

/// Which firmware booted us, read from the memory map.
///
/// `bootloader` 0.11 has no explicit flag for it, but each of its two stages
/// reports the firmware's own memory types in a different variant: the UEFI
/// stage turns every non-conventional UEFI memory type into
/// [`MemoryRegionKind::UnknownUefi`] (runtime services, ACPI, MMIO, reserved),
/// and the BIOS stage turns every non-usable E820 type into
/// [`MemoryRegionKind::UnknownBios`] (the reserved BIOS area and ROM below
/// 1 MiB at the least). Real firmware always reports some of these, so the
/// variant that dominates names the firmware. The map is firmware data: the
/// count is bounded by the slice and a map with neither is reported as
/// [`Media::Unknown`], never guessed. Pure: the suite feeds it synthetic maps.
pub fn detect_media(regions: &[MemoryRegion]) -> Media {
    let (mut uefi, mut bios) = (0usize, 0usize);
    for region in regions {
        match region.kind {
            MemoryRegionKind::UnknownUefi(_) => uefi += 1,
            MemoryRegionKind::UnknownBios(_) => bios += 1,
            _ => {}
        }
    }
    match uefi.cmp(&bios) {
        core::cmp::Ordering::Greater => Media::Uefi,
        core::cmp::Ordering::Less => Media::Bios,
        core::cmp::Ordering::Equal => Media::Unknown,
    }
}
