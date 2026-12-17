//! The diagnostic walk (`arch::pagewalk`), which since A7 reads the
//! backend's own `aspace::chain` rather than walking `CR3` itself: it stops
//! where the CPU does (the first absent entry or a leaf, 4 KiB or huge), its
//! leaf names the frame the address really reaches, and its two questions
//! (`writable`, `user_access_allowed`) answer from every level.

use super::*;
use crate::arch::aspace::entry::{ADDR, HUGE, PRESENT};
use crate::arch::pagewalk::{self, LEVELS};
use crate::mem::{PhysAddr, PAGE_SIZE};

/// The walk of `addr` has the shape the CPU's has: present tables down to
/// the last entry, which is absent or a leaf, and nothing past it.
fn well_formed(addr: u64) -> Result<(), String> {
    let (entries, count) = pagewalk::walk(addr);
    check!(
        (1..=LEVELS.len()).contains(&count),
        "{addr:#x}: {count} entries"
    );
    for (depth, entry) in entries.iter().enumerate().take(count - 1) {
        check!(
            entry & PRESENT != 0 && (depth == 0 || entry & HUGE == 0),
            "{addr:#x}: entry {depth} ({entry:#x}) ends the walk but it went on"
        );
    }
    let last = entries[count - 1];
    check!(
        last & PRESENT == 0 || count == LEVELS.len() || last & HUGE != 0,
        "{addr:#x}: the walk stopped at a table ({last:#x})"
    );
    check!(
        entries[count..].iter().all(|&entry| entry == 0),
        "{addr:#x}: entries past the end"
    );
    Ok(())
}

/// A word on this stack, an address in the physical map and a lower-half
/// address the kernel task has no page at: each walk is well formed, the
/// stack word's leaf is the page holding the word, and the kernel's own
/// pages are writable but never a user's.
pub(super) fn stops_where_the_cpu_does() -> Result<(), String> {
    let probe: u64 = 0x5eed_cafe_f00d_d00d;
    // Kept in memory, at the address the walk is asked about.
    let at = core::hint::black_box(core::ptr::addr_of!(probe)) as u64;
    let mapped = crate::mem::phys_view(PhysAddr::new(PAGE_SIZE), 8) as u64;
    for addr in [at, mapped, PAGE_SIZE] {
        well_formed(addr)?;
    }
    let (entries, count) = pagewalk::walk(at);
    let leaf = entries[count - 1];
    check!(leaf & PRESENT != 0, "the stack's walk ends absent");
    // A 4 KiB leaf, or a huge one whose page is `1 << shift` bytes (its
    // PAT bit 12 is below the page's address bits, so the mask drops it).
    let size = 1u64 << LEVELS[count - 1].1;
    let frame = leaf & ADDR & !(size - 1);
    let offset = at & (size - 1);
    // SAFETY: `frame` is the present leaf of a live stack page, and the
    // physical map covers every frame; one aligned 8-byte read.
    let seen = unsafe {
        crate::mem::phys_view(PhysAddr::new(frame + offset), 8)
            .cast::<u64>()
            .read_volatile()
    };
    check!(
        seen == probe,
        "the leaf names {frame:#x}, which holds {seen:#x}"
    );
    check!(pagewalk::writable(at), "the stack is not writable");
    check!(
        !pagewalk::user_access_allowed(at, false, false),
        "ring 3 may read the kernel stack"
    );
    check!(
        !pagewalk::writable(PAGE_SIZE) && !pagewalk::user_access_allowed(PAGE_SIZE, false, false),
        "an absent page answers as mapped"
    );
    Ok(())
}

/// Every 2 MiB of the physical map's first 4 GiB and of a span around this
/// stack, many times over: each walk well formed and repeatable.
pub(super) fn soak() -> Result<(), String> {
    const STEP: u64 = 2 << 20;
    let probe = 0u64;
    let stack = core::ptr::addr_of!(probe) as u64 & !(PAGE_SIZE - 1);
    let map = crate::mem::phys_view(PhysAddr::new(0), 8) as u64;
    for round in 0..4 {
        for i in 0..2048u64 {
            let addr = map + i * STEP;
            well_formed(addr)?;
            check!(
                pagewalk::walk(addr) == pagewalk::walk(addr),
                "round {round}: two walks of {addr:#x} differ"
            );
        }
        for page in 0..64u64 {
            well_formed(stack.wrapping_sub(32 * PAGE_SIZE) + page * PAGE_SIZE)?;
        }
    }
    Ok(())
}
