//! Memory management: physical frames, kernel paging, the slab allocator, and
//! the heap.

pub mod accounting;
mod addr;
mod aspace;
mod cow;
pub mod dma;
pub mod filemap;
pub mod frames;
mod heap;
pub mod layout;
pub mod memfd;
pub mod mmio;
pub mod oom;
mod pagefault;
mod protect;
pub mod pte;
mod reclaim;
mod regions;
mod resident;
/// TLB shootdown (S8.2): the one place a mapping is invalidated everywhere
/// it may be cached.
pub mod tlb;
use reclaim::free_window_tables;
pub use reclaim::reclaim_empty_tables;
pub mod fbwindow;
pub mod slab;
mod table_guard;
mod unmap;
pub mod untouched;
mod uspace;
pub mod vma;
pub mod wc;
pub use addr::{PhysAddr, UserAddr};
pub use aspace::AddressSpace;
pub use cow::clone_user_table;
pub use dma::{dma_alloc, dma_stats};
pub use frames::*;
#[cfg(lazyos_tests)]
pub use pagefault::{cow_fault, demand_fault};
pub use pagefault::{cow_resolve, demand_resolve, Resolve};
pub use protect::protect_range;
pub use resident::{missing_tables, resident_pages};
pub use table_guard::UserTableGuard;
pub use unmap::{remap_page, unmap_range};
pub use uspace::*;

use bootloader_api::info::{MemoryRegionKind, Optional};
use bootloader_api::BootInfo;
use core::sync::atomic::{AtomicU64, Ordering};
use spin::Mutex;
use x86_64::registers::control::Cr3;
use x86_64::structures::idt::PageFaultErrorCode;
use x86_64::structures::paging::mapper::MapToError;
use x86_64::structures::paging::{
    FrameAllocator, Mapper, OffsetPageTable, Page, PageTable, PageTableFlags, PhysFrame, Size4KiB,
};
use x86_64::VirtAddr;

use crate::error::{kstop, KError};

pub use heap::HEAP_START;
pub use layout::*;
#[cfg(lazyos_tests)]
pub use regions::PHYS_LIMIT;
pub use regions::{Regions, MAX_REGIONS};

/// Physical address of the kernel's (boot) PML4, recorded by [`init`]: the
/// table heap growth maps into, whatever address space is active.
static KERNEL_PML4: AtomicU64 = AtomicU64::new(0);
/// The boot PML4 recorded by [`init`]: the kernel half every address space
/// copies.
pub(crate) fn boot_table() -> PhysAddr {
    PhysAddr::new(KERNEL_PML4.load(Ordering::Relaxed))
}

/// The boot address space: the machine-wide kernel half alone, which an idle
/// CPU and a CPU coming up run on.
pub fn boot_space() -> AddressSpace {
    AddressSpace::from_root(boot_table())
}

/// Usable RAM in bytes, as the memory map reported it.
static USABLE_RAM: AtomicU64 = AtomicU64::new(0);
/// What the boot memory map says of the SMP trampoline page
/// (`arch::smp::TRAMPOLINE_PHYS`), one of the `LOW_PAGE_*` values.
static LOW_PAGE: AtomicU64 = AtomicU64::new(LOW_PAGE_UNLISTED);
/// The page is in no region of the map.
pub const LOW_PAGE_UNLISTED: u64 = 0;
/// Wholly inside one `Usable` region.
pub const LOW_PAGE_USABLE: u64 = 1;
/// Overlaps a region of another kind (the bootloader's, firmware's, ...).
pub const LOW_PAGE_OTHER: u64 = 2;

/// Classify the trampoline page against the boot memory map. The frame
/// allocator never hands out anything below `LOWEST_FRAME` (1 MiB), so the
/// page is the kernel's to write exactly when the map calls it usable RAM.
fn low_page_kind(regions: impl Iterator<Item = (u64, u64, MemoryRegionKind)>) -> u64 {
    let (start, end) = (
        crate::arch::smp::TRAMPOLINE_PHYS,
        crate::arch::smp::TRAMPOLINE_PHYS + PAGE_SIZE,
    );
    let mut kind = LOW_PAGE_UNLISTED;
    for (from, to, region) in regions {
        if to <= start || from >= end {
            continue;
        }
        if region != MemoryRegionKind::Usable || from > start || to < end {
            return LOW_PAGE_OTHER;
        }
        kind = LOW_PAGE_USABLE;
    }
    kind
}

/// What the boot memory map said of the SMP trampoline page (`LOW_PAGE_*`).
pub fn trampoline_page_kind() -> u64 {
    LOW_PAGE.load(Ordering::Relaxed)
}

/// Usable RAM in bytes (the merged usable regions of the memory map).
pub fn usable_ram() -> u64 {
    USABLE_RAM.load(Ordering::Relaxed)
}

#[cfg(lazyos_tests)]
pub use heap::harness as heap_harness;
#[cfg(lazyos_tests)]
pub use heap::small_live as heap_small_live;
pub use heap::{locked as heap_locked, HeapStats};

/// Snapshot of the kernel heap's counters; see [`HeapStats`]. The system-stats
/// syscall (issue #144) uses this for its `slab/heap usage` fields.
pub fn heap_stats() -> HeapStats {
    heap::stats()
}

/// Map one page in the active page table. Returns false on failure.
///
/// Part of the public paging surface (issue #55 moved user mappings to
/// [`map_page_in`] plus the VMA layer); kept for callers that own the active
/// table, and used by tests.
#[allow(dead_code)]
pub fn map_page(virt: VirtAddr, phys: PhysAddr, flags: PageTableFlags) -> bool {
    map_page_in(active_space(), virt, phys, flags)
}

/// Physical frame of the currently active (kernel) page table.
pub fn kernel_table() -> PhysAddr {
    let (frame, _) = Cr3::read();
    frame.start_address().into()
}

/// The address space active on this CPU: the handle [`switch_to`] (or, on
/// the boot CPU, [`init`]) published, never one rebuilt from the table
/// register, so it carries the space's identity and not only its root.
pub fn active_space() -> AddressSpace {
    let space = AddressSpace::from_raw(
        crate::arch::cpu::local()
            .space
            .load(core::sync::atomic::Ordering::Acquire),
    );
    // The published space and the loaded table must agree: a table loaded
    // by anything but `switch_to` would leave them apart.
    #[cfg(lazyos_tests)]
    assert_eq!(
        space.root(),
        kernel_table(),
        "mem: published space is stale"
    );
    space
}

/// Initialise frame allocation and the kernel heap.
pub fn init(boot_info: &'static mut BootInfo) {
    let offset = match boot_info.physical_memory_offset {
        Optional::Some(offset) => VirtAddr::new(offset),
        Optional::None => panic!("bootloader did not map physical memory"),
    };
    PHYS_OFFSET.store(offset.as_u64(), Ordering::Relaxed);

    // Turn on EFER.NXE before building any VMA-derived mapping: `prot_flags`
    // sets the NX bit for non-executable pages, and with NXE off that bit is
    // reserved and would fault on every access. Long mode on every CPU we
    // target (and QEMU) supports no-execute.
    // Safety: runs once at boot before any other CPU state depends on EFER.
    unsafe {
        use x86_64::registers::model_specific::{Efer, EferFlags};
        Efer::update(|flags| flags.insert(EferFlags::NO_EXECUTE_ENABLE));
    }

    LOW_PAGE.store(
        low_page_kind(
            boot_info
                .memory_regions
                .iter()
                .map(|r| (r.start, r.end, r.kind)),
        ),
        Ordering::Relaxed,
    );
    // Gather the usable regions (merged, sorted, clamped away from the low
    // megabyte that holds the kernel and the bootloader's metadata).
    let mut regions = Regions::gather(
        boot_info
            .memory_regions
            .iter()
            .filter(|r| r.kind == MemoryRegionKind::Usable)
            .map(|r| (r.start, r.end)),
    );
    // Carve the refcount table out of the first region with room: one `u32`
    // per frame up to the highest usable address. When nothing can hold it,
    // the highest region (what makes it big) is given up and placement is
    // retried, so a map with one absurd range still boots with the rest.
    let (table_phys, table_frames) = loop {
        let table_entries = (regions.highest().max(LOWEST_FRAME) / PAGE_SIZE) as usize;
        let table_bytes = table_entries * core::mem::size_of::<u32>();
        let table_frames = table_bytes.div_ceil(PAGE_SIZE as usize);
        if let Some(phys) = place_table(&regions.starts, &regions.ends, regions.count, table_frames)
        {
            break (phys, table_frames);
        }
        if regions.count == 0 {
            // Boot has no caller to propagate a placement failure to.
            kstop(KError::OutOfMemory, "no room for the frame refcount table");
        }
        regions.drop_highest();
    };
    if regions.dropped > 0 {
        serial_println!(
            "mem: {} KiB of usable RAM left out (more than {} disjoint regions, or out of reach)",
            regions.dropped / 1024,
            MAX_REGIONS
        );
    }
    let (starts, ends, count) = (regions.starts, regions.ends, regions.count);
    let highest = regions.highest().max(LOWEST_FRAME);
    let ram = regions.bytes();
    USABLE_RAM.store(ram, Ordering::Relaxed);
    let table_bytes = table_frames * PAGE_SIZE as usize;

    let mut frames = Frames {
        starts,
        ends,
        count,
        refcounts: table_phys,
        ledger: membook::frames::Ledger::new(),
        untouched: untouched::Untouched::new(&starts),
        pool: dma::DmaPool::empty(),
        total: 0,
        reserved: table_frames,
    };
    // Zero the table and reserve its frames; `RESERVED` entries keep them out
    // of circulation. Safety: the table is a reserved contiguous run.
    unsafe {
        core::ptr::write_bytes(
            phys_view(PhysAddr::new(table_phys), table_bytes),
            0,
            table_bytes,
        );
    }
    for i in 0..table_frames as u64 {
        frames.set_refcount(Frames::index(table_phys + i * PAGE_SIZE), RESERVED);
    }
    // Frames are not linked yet: `untouched` hands them out on demand.
    let in_regions: usize = (0..count)
        .map(|i| untouched::Untouched::frames_in(starts[i], ends[i]))
        .sum();
    // Reserve the DMA pool once, from the memory map (issue #241): its frames
    // stay in the refcount table but are marked `RESERVED` while free, so the
    // general allocator (which skips `RESERVED` in `pop_free`) never hands them
    // out, and they are excluded from `total`/`free` like the metadata table.
    let mut pool_pages = 0usize;
    let pool_bytes = crate::limits::dma_pool_bytes(ram);
    if let Some((base, pages)) = dma::choose_pool(&regions, pool_bytes, table_phys, table_frames) {
        frames.pool.reserve(base, pages);
        for page in 0..u64::from(pages) {
            frames.set_refcount(Frames::index(base + page * PAGE_SIZE), RESERVED);
        }
        pool_pages = pages as usize;
    }
    frames.total = in_regions - table_frames - pool_pages;
    let boot = frames.stats();
    *FRAMES.lock() = Some(frames);
    // The slab allocator needs only frames and the physical-memory mapping, so
    // it is usable from this point on, before the heap below is mapped. Its
    // oversized fallback is the only path that needs the heap.
    serial_println!(
        "mem: {} frames usable ({} MiB), {} reserved, {} free",
        boot.total,
        boot.total as u64 * PAGE_SIZE / (1024 * 1024),
        boot.reserved,
        boot.free
    );

    serial_println!(
        "mem: {} MiB in {} regions, highest {:#x}, DMA pool {} KiB",
        ram >> 20,
        count,
        highest,
        pool_pages * PAGE_SIZE as usize / 1024
    );

    let (pml4, _) = Cr3::read();
    KERNEL_PML4.store(pml4.start_address().as_u64(), Ordering::Relaxed);
    crate::arch::layout::check_kernel_table(pml4.start_address().into());
    // The boot CPU runs on the boot table without a `switch_to`: publish it.
    crate::arch::cpu::local()
        .space
        .store(boot_space().raw(), Ordering::Release);

    // Map the initial kernel heap; it grows on demand from here.
    let initial = crate::limits::heap_initial_bytes(ram);
    if map_kernel_range(HEAP_START, initial / PAGE_SIZE) * PAGE_SIZE != initial {
        kstop(KError::OutOfMemory, "out of frames mapping the heap");
    }
    // Safety: the range was just mapped writable and is otherwise unused.
    unsafe { heap::init(initial) };
}

/// Map `pages` fresh frames at `start` in the kernel's own table, writable
/// and no-execute, for kernel-half ranges every address space shares (the
/// heap). Stops at the first failure and returns how many pages it mapped.
/// The caller owns `[start, start + pages * 4 KiB)` and nothing else maps it.
pub(crate) fn map_kernel_range(start: u64, pages: u64) -> u64 {
    let table = AddressSpace::from_root(PhysAddr::new(KERNEL_PML4.load(Ordering::Relaxed)));
    let flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::NO_EXECUTE;
    for index in 0..pages {
        let Some(frame) = alloc_frame() else {
            return index;
        };
        let va = VirtAddr::new(start + index * PAGE_SIZE);
        if !map_page_in(table, va, frame, flags) {
            free_frame(frame);
            return index;
        }
    }
    pages
}

/// Find the first region with room for `frame_count` contiguous frames and
/// return the frame-aligned physical address for the refcount table.
fn place_table(
    starts: &[u64; MAX_REGIONS],
    ends: &[u64; MAX_REGIONS],
    count: usize,
    frame_count: usize,
) -> Option<u64> {
    let bytes = frame_count as u64 * PAGE_SIZE;
    for i in 0..count {
        let start = (starts[i] + PAGE_SIZE - 1) & !(PAGE_SIZE - 1);
        if start + bytes <= ends[i] {
            return Some(start);
        }
    }
    None
}
