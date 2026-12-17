//! `platform::handoff`'s translation of the PC loader's structures into the
//! kernel's own (S12): the framebuffer's pixel format and geometry, and the
//! memory map's usable flag. Run from `boot_media_suite`'s table.

use crate::gfx::{FrameBufferInfo, PixelFormat};
use crate::platform::handoff::{screen, MemoryMap, Region};
use crate::tests::*;
use bootloader_api::info::{self, MemoryRegion, MemoryRegionKind};

fn loader_screen(pixel_format: info::PixelFormat) -> info::FrameBufferInfo {
    info::FrameBufferInfo {
        byte_len: 1280 * 4 * 800,
        width: 1024,
        height: 800,
        pixel_format,
        bytes_per_pixel: 4,
        stride: 1280,
    }
}

/// Every geometry field is copied as is (stride, not width, spaces the
/// lines) and each pixel format maps to its kernel twin.
pub fn screen_keeps_geometry_and_format() -> Result<(), String> {
    let formats = [
        (info::PixelFormat::Rgb, PixelFormat::Rgb),
        (info::PixelFormat::Bgr, PixelFormat::Bgr),
        (info::PixelFormat::U8, PixelFormat::U8),
        (
            info::PixelFormat::Unknown {
                red_position: 16,
                green_position: 8,
                blue_position: 0,
            },
            PixelFormat::Unknown {
                red_position: 16,
                green_position: 8,
                blue_position: 0,
            },
        ),
    ];
    for (loader, kernel) in formats {
        let got = screen(loader_screen(loader));
        let want = FrameBufferInfo {
            byte_len: 1280 * 4 * 800,
            width: 1024,
            height: 800,
            pixel_format: kernel,
            bytes_per_pixel: 4,
            stride: 1280,
        };
        check!(got == want, "{loader:?}: {got:?}, want {want:?}");
    }
    Ok(())
}

static MAP: [MemoryRegion; 4] = [
    MemoryRegion {
        start: 0,
        end: 0x9_F000,
        kind: MemoryRegionKind::Usable,
    },
    MemoryRegion {
        start: 0x10_0000,
        end: 0x20_0000,
        kind: MemoryRegionKind::Bootloader,
    },
    MemoryRegion {
        start: 0x20_0000,
        end: 0x800_0000,
        kind: MemoryRegionKind::Usable,
    },
    MemoryRegion {
        start: 0xFEC0_0000,
        end: 0xFEC0_1000,
        kind: MemoryRegionKind::UnknownBios(2),
    },
];

/// Every region comes through in order with its bounds; only the loader's
/// `Usable` kind is usable (its own memory and firmware's are not).
pub fn memory_map_marks_only_usable() -> Result<(), String> {
    let map = MemoryMap::over(&MAP);
    let mut count = 0;
    for (got, from) in map.regions().zip(MAP.iter()) {
        let want = Region {
            start: from.start,
            end: from.end,
            usable: from.kind == MemoryRegionKind::Usable,
        };
        check!(got == want, "region {count}: {got:?}, want {want:?}");
        count += 1;
    }
    check!(count == MAP.len(), "{count} regions of {}", MAP.len());
    let usable = map.regions().filter(|r| r.usable).count();
    check!(usable == 2, "{usable} usable regions, want 2");
    Ok(())
}
