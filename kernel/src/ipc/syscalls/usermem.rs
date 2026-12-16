//! User pointer validation and copying.

use super::*;
use crate::mem::layout::{self, PAGE_SHIFT, PAGE_SIZE};
use crate::mem::UserAddr;

// Page-table entry bits and the raw entry reader live in `mem::pte`.
use crate::mem::AddressSpace;
use pte::{
    ADDR as PTE_ADDR, HUGE as PTE_HUGE, PRESENT as PTE_PRESENT, USER as PTE_USER,
    WRITABLE as PTE_WRITABLE,
};

/// Read one 64-bit page-table entry at `phys`.
pub(super) fn entry_at(phys: u64, index: usize) -> u64 {
    // Safety: `phys` names a live page table reachable through the physical
    // memory map, and `index` is masked to 9 bits by every caller.
    unsafe { pte::read(PhysAddr::new(phys), index) }
}

/// Validate that `[ptr, ptr + len)` is a user range the caller may access.
///
/// `write` also requires writability (privatizing a COW page when needed).
/// Not-present pages inside an `Anon`/`Heap` VMA are materialized exactly as a
/// page fault would. Fails fast with `-EFAULT`; allocates nothing for a range
/// that is not the caller's.
pub(crate) fn access_range(ptr: u64, len: usize, write: bool) -> Result<(), i64> {
    if len == 0 {
        return Ok(());
    }
    // The whole range must be user memory (S5); the walk below decides
    // what is mapped in it.
    let start = UserAddr::range(ptr, len as u64).ok_or(errno::EFAULT)?;
    let end = start.as_u64() + len as u64;
    let table = mem::active_space();
    stable(|| {
        let mut va = layout::page_down(ptr);
        let mut pages = 0u32;
        while va < end {
            translate(table, va, write)?;
            va += PAGE_SIZE;
            // A terabyte-long range of demand-zero memory is millions of
            // frames to materialise with interrupts off.
            pages += 1;
            if pages.is_multiple_of(256) {
                crate::latency::window::poll_point();
            }
        }
        Ok(())
    })
}

/// Run a validation of user memory until no fault in it can have parked the
/// task: a fault that reads a file (`mem::filemap`) lets other tasks run, and
/// a thread of the same address space may then unmap what was validated
/// before it. A validation that saw such a fault is repeated (the pages are
/// present by then, so the second pass does not park); one that keeps being
/// disturbed is `-EFAULT` rather than trusted.
fn stable<R>(mut validate: impl FnMut() -> Result<R, i64>) -> Result<R, i64> {
    for _ in 0..8 {
        let epoch = mem::filemap::fault_epoch();
        let result = validate()?;
        if mem::filemap::fault_epoch() == epoch {
            return Ok(result);
        }
    }
    Err(errno::EFAULT)
}

/// Like [`access_range`] for a read, but it only looks: a page that is not
/// present is `-EFAULT` even inside an `Anon`/`Heap` VMA, nothing is
/// materialized and nothing is allocated. For diagnostics that run while a
/// task is being ended (the fault report), which must not change the memory
/// they describe.
pub(crate) fn access_resident(ptr: u64, len: usize) -> Result<(), i64> {
    if len == 0 {
        return Ok(());
    }
    // The whole range must be user memory (S5); the walk below decides
    // what is mapped in it.
    let start = UserAddr::range(ptr, len as u64).ok_or(errno::EFAULT)?;
    let end = start.as_u64() + len as u64;
    let table = mem::active_space();
    let mut va = layout::page_down(ptr);
    while va < end {
        walk(table, va, false, false)?;
        va += PAGE_SIZE;
    }
    Ok(())
}

/// Translate one user virtual address in `table` to a kernel-accessible
/// physical address (page base plus the in-page offset). `-EFAULT` when the
/// range is not present/accessible to user mode.
pub(super) fn translate(space: AddressSpace, va: u64, write: bool) -> Result<u64, i64> {
    walk(space, va, write, true)
}

/// A page that is not present: demand-materialized as a fault would when
/// `demand`, else `-EFAULT` (the caller must not change the address space).
fn missing(space: AddressSpace, va: u64, write: bool, demand: bool) -> Result<u64, i64> {
    if demand {
        materialize(space, va, write)
    } else {
        Err(errno::EFAULT)
    }
}

/// The page-table walk behind [`translate`] and [`access_resident`].
fn walk(space: AddressSpace, va: u64, write: bool, demand: bool) -> Result<u64, i64> {
    let table = space.root();
    if UserAddr::new(va).is_none() {
        return Err(errno::EFAULT);
    }
    let l4 = entry_at(table.as_u64(), ((va >> 39) & 0x1ff) as usize);
    if l4 & PTE_PRESENT == 0 {
        return missing(space, va, write, demand);
    }
    if l4 & PTE_USER == 0 {
        return Err(errno::EFAULT);
    }
    let l3 = entry_at(l4 & PTE_ADDR, ((va >> 30) & 0x1ff) as usize);
    if l3 & PTE_PRESENT == 0 {
        return missing(space, va, write, demand);
    }
    if l3 & PTE_USER == 0 {
        return Err(errno::EFAULT);
    }
    if l3 & PTE_HUGE != 0 {
        if write && l3 & PTE_WRITABLE == 0 {
            return Err(errno::EFAULT);
        }
        return Ok((l3 & PTE_ADDR) + (va & ((1 << 30) - 1)));
    }
    let l2 = entry_at(l3 & PTE_ADDR, ((va >> 21) & 0x1ff) as usize);
    if l2 & PTE_PRESENT == 0 {
        return missing(space, va, write, demand);
    }
    if l2 & PTE_USER == 0 {
        return Err(errno::EFAULT);
    }
    if l2 & PTE_HUGE != 0 {
        if write && l2 & PTE_WRITABLE == 0 {
            return Err(errno::EFAULT);
        }
        return Ok((l2 & PTE_ADDR) + (va & ((1 << 21) - 1)));
    }
    let l1 = entry_at(l2 & PTE_ADDR, ((va >> 12) & 0x1ff) as usize);
    if l1 & PTE_PRESENT == 0 {
        return missing(space, va, write, demand);
    }
    // Device MMIO is never a syscall buffer: it is not RAM (issue #240).
    if l1 & PTE_USER == 0 || l1 & pte::MMIO != 0 {
        return Err(errno::EFAULT);
    }
    if write && l1 & PTE_WRITABLE == 0 {
        // A shared COW page: privatize it, then re-walk for the new frame.
        match mem::cow_resolve(space, layout::page_down(va)) {
            mem::Resolve::Handled => {}
            // No frame for the copy: a shortage, not a bad pointer.
            mem::Resolve::OutOfFrames => return Err(errno::ENOMEM),
            mem::Resolve::Refused => return Err(errno::EFAULT),
        }
        return walk(space, va, write, demand);
    }
    Ok((l1 & PTE_ADDR) + layout::page_offset(va))
}

/// Resolve a not-present page through the demand-zero path, then translate.
///
/// Only `Anon`/`Heap` VMAs materialize (see `mem::demand_fault`); anything else
/// is `-EFAULT`. The kernel already resolved faults through this path for user
/// tasks, so the copy helper uses the same rule instead of relying on a fault.
pub(super) fn materialize(space: AddressSpace, va: u64, write: bool) -> Result<u64, i64> {
    let mut error = PageFaultErrorCode::empty();
    if write {
        error.insert(PageFaultErrorCode::CAUSED_BY_WRITE);
    }
    match mem::demand_resolve(space, va, error) {
        mem::Resolve::Handled => {}
        mem::Resolve::OutOfFrames => return Err(errno::ENOMEM),
        mem::Resolve::Refused => return Err(errno::EFAULT),
    }
    translate(space, va, write)
}

/// Copy `len` bytes from a user range into a fresh `Vec`, walking the page
/// tables once per page (P6.3): each page is translated (and materialized,
/// as a fault would) right before its bytes are copied, so a bad page fails
/// the copy with `-EFAULT` before anything of the result is visible.
pub(super) fn copy_in(ptr: u64, len: usize) -> Result<Vec<u8>, i64> {
    ptr.checked_add(len as u64).ok_or(errno::EFAULT)?;
    let table = mem::active_space();
    let mut out: Vec<u8> = Vec::with_capacity(len);
    let mut done = 0usize;
    while done < len {
        // `ptr + len` does not overflow (checked above), so this add is safe
        // for every `done < len`.
        let va = ptr + done as u64;
        let phys = translate(table, va, false)?;
        let chunk = ((PAGE_SIZE - layout::page_offset(va)) as usize).min(len - done);
        let src = mem::phys_view(PhysAddr::new(phys), chunk);
        // Safety: `phys` is a live user frame mapped through the kernel's
        // physical map, and `chunk` stays inside the page it points into.
        unsafe {
            core::ptr::copy_nonoverlapping(src, out.as_mut_ptr().add(done), chunk);
        }
        done += chunk;
    }
    // Safety: the loop wrote exactly `len` initialized bytes.
    unsafe { out.set_len(len) };
    Ok(out)
}

/// Copy a fixed-size user block (the syscall's argument block) onto the
/// stack: no allocation, one page walk per page.
pub(super) fn copy_in_array<const N: usize>(ptr: u64) -> Result<[u8; N], i64> {
    ptr.checked_add(N as u64).ok_or(errno::EFAULT)?;
    let table = mem::active_space();
    let mut out = [0u8; N];
    let mut done = 0usize;
    while done < N {
        let va = ptr + done as u64;
        let phys = translate(table, va, false)?;
        let chunk = ((PAGE_SIZE - layout::page_offset(va)) as usize).min(N - done);
        let src = mem::phys_view(PhysAddr::new(phys), chunk);
        // Safety: `phys` is a live user frame mapped through the kernel's
        // physical map, and `chunk` stays inside the page it points into and
        // inside `out`.
        unsafe { core::ptr::copy_nonoverlapping(src, out.as_mut_ptr().add(done), chunk) };
        done += chunk;
    }
    Ok(out)
}

/// Copy `bytes` into a validated, writable user range.
///
/// Shared with the read-only monitor syscalls (`sysinfo`, `sys_tasks`) so an
/// unprivileged caller can never aim a kernel write at a kernel or unmapped
/// address: the whole range is checked before a byte is written.
pub(crate) fn copy_out(ptr: u64, bytes: &[u8]) -> Result<(), i64> {
    let table = mem::active_space();
    // The whole range is checked before a byte is written. Ranges of up to
    // `CACHED` pages (every argument block and nearly every parcel) keep the
    // translations of that check, so each page is walked once (P6.3).
    const CACHED: usize = 16;
    let end = ptr.checked_add(bytes.len() as u64).ok_or(errno::EFAULT)?;
    let first = layout::page_down(ptr);
    let pages = if bytes.is_empty() {
        0
    } else {
        ((end - 1 - first) >> PAGE_SHIFT) as usize + 1
    };
    let mut frames = [0u64; CACHED];
    if pages <= CACHED {
        stable(|| {
            for (index, frame) in frames.iter_mut().enumerate().take(pages) {
                *frame =
                    layout::page_down(translate(table, first + index as u64 * PAGE_SIZE, true)?);
            }
            Ok(())
        })?;
    } else {
        access_range(ptr, bytes.len(), true)?;
    }
    let mut done = 0usize;
    while done < bytes.len() {
        let va = ptr + done as u64;
        let phys = if pages <= CACHED {
            frames[((va - first) >> PAGE_SHIFT) as usize] + layout::page_offset(va)
        } else {
            translate(table, va, true)?
        };
        let chunk = ((PAGE_SIZE - layout::page_offset(va)) as usize).min(bytes.len() - done);
        let dst = mem::phys_view(PhysAddr::new(phys), chunk);
        // Safety: `phys` is a live writable user frame mapped through the
        // kernel's physical map, and `chunk` stays inside the page.
        unsafe {
            core::ptr::copy_nonoverlapping(bytes.as_ptr().add(done), dst, chunk);
        }
        done += chunk;
    }
    Ok(())
}
