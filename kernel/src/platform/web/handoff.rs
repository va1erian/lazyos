//! S12 on WebAssembly: there is no loader. The host instantiates the kernel
//! module and calls its `lazyos_start` export, which grows the linear memory
//! to the layout's size (`arch::layout`) and hands `kernel_main` what a
//! loader would: one usable region of frames, the physical map at the
//! kernel base, the console's framebuffer, and (stage WA2b) the boot volume
//! the host holds for this run, laid at the top of the memory, out of the
//! frames, as a loader lays a ramdisk.

use crate::arch::layout::{
    FRAMEBUFFER, FRAMEBUFFER_BYTES, HEAP_OFFSET, KERNEL_BASE, MEMORY_BYTES, RAM_BYTES, RAM_START,
};
use crate::boot_media::Media;
use crate::gfx::{FrameBufferInfo, PixelFormat};

/// The console's size, in pixels (4 bytes each), and where it starts: the
/// screen the page shows (`screen`).
pub const SCREEN_WIDTH: usize = 1024;
pub const SCREEN_HEIGHT: usize = 768;
pub const SCREEN_BASE: usize = FRAMEBUFFER as usize;
const WIDTH: usize = SCREEN_WIDTH;
const HEIGHT: usize = SCREEN_HEIGHT;

/// The bytes of a WebAssembly page, the unit `memory.grow` counts in.
const WASM_PAGE: usize = 64 * 1024;

extern "C" {
    /// The end of the module's data and stack (`wasm-ld`'s symbol): the
    /// first byte the layout's fixed ranges may use.
    static __heap_base: u8;
}

/// The host's entry: grow the memory, then boot as from a loader.
#[no_mangle]
pub extern "C" fn lazyos_start() {
    let image_end = core::ptr::addr_of!(__heap_base) as usize;
    if image_end as u64 > FRAMEBUFFER {
        // No console yet: the host sees the trap and this message's absence.
        panic!("the kernel image ends at {image_end:#x}, above the framebuffer");
    }
    let have = core::arch::wasm32::memory_size(0) * WASM_PAGE;
    let want = MEMORY_BYTES as usize;
    if have < want && core::arch::wasm32::memory_grow(0, (want - have) / WASM_PAGE) == usize::MAX {
        panic!("the host refused {want} bytes of linear memory");
    }
    let ramdisk = load_ramdisk();
    // The frames the kernel manages: everything above the heap, below the
    // boot volume.
    let ram_end = ramdisk.map_or(MEMORY_BYTES, |disk| disk.addr - KERNEL_BASE);
    let handoff = Handoff {
        memory: MemoryMap([Region {
            start: RAM_START,
            end: ram_end,
            usable: true,
        }]),
        framebuffer: Some(Framebuffer {
            base: SCREEN_BASE,
            info: FrameBufferInfo {
                byte_len: WIDTH * HEIGHT * 4,
                width: WIDTH,
                height: HEIGHT,
                pixel_format: PixelFormat::Bgr,
                bytes_per_pixel: 4,
                stride: WIDTH,
            },
        }),
        firmware: Firmware::None,
        boot_media: Media::Unknown,
        ramdisk,
        phys_offset: Some(KERNEL_BASE),
    };
    const _: () = assert!((WIDTH * HEIGHT * 4) as u64 <= FRAMEBUFFER_BYTES);
    const _: () = assert!(FRAMEBUFFER < HEAP_OFFSET);
    crate::kernel_main(handoff)
}

/// Everything the kernel takes from the loader.
pub struct Handoff {
    /// The physical memory map.
    pub memory: MemoryMap,
    /// The screen, if any.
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

/// The framebuffer: its kernel virtual address and geometry.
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
pub struct MemoryMap([Region; 1]);

impl MemoryMap {
    /// The map's ranges.
    pub fn regions(&self) -> impl Iterator<Item = Region> + '_ {
        self.0.iter().copied()
    }
}

/// At most half the frames may go to the boot volume.
const MAX_RAMDISK: u64 = RAM_BYTES / 2;

/// Copy the host's boot volume, if it holds one, to the top of the memory:
/// the range the frames then stop below.
fn load_ramdisk() -> Option<Ramdisk> {
    let len = super::host::ramdisk_len() as u64;
    if len == 0 {
        return None;
    }
    let span = len.next_multiple_of(crate::arch::layout::PAGE_SIZE);
    if span > MAX_RAMDISK {
        panic!("the host's boot volume ({len} bytes) is larger than {MAX_RAMDISK}");
    }
    let offset = MEMORY_BYTES - span;
    // SAFETY: `[offset, offset + len)` is inside the memory the boot just
    // grew to `MEMORY_BYTES`, above the heap and below its end, and nothing
    // owns it yet: the frames stop below it (the caller's map).
    let bytes =
        unsafe { core::slice::from_raw_parts_mut(offset as usize as *mut u8, len as usize) };
    super::host::ramdisk_read(bytes);
    Some(Ramdisk {
        addr: KERNEL_BASE + offset,
        len,
    })
}

/// Take the firmware's description of the machine: there is none.
pub fn adopt_firmware(_firmware: Firmware) {}
