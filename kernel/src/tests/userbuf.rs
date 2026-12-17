//! Real user memory for the suite: pages mapped into the current task's
//! space and reached only through `user_ptr`'s copies, as a syscall's buffer
//! is. A case that hands the syscall surface a [`UserBuf`] rather than a
//! kernel buffer runs on any backend, including one where a program's memory
//! is not the kernel's (WebAssembly, docs/arch-abstraction-plan.md 5.2),
//! where the trusted-pointer mode (`user_ptr::set_trust_kernel_pointers`)
//! cannot exist.

use crate::mem::AddressSpace;
use crate::tests::*;
use core::sync::atomic::{AtomicU64, Ordering};

/// Which of [`UserBuf`]'s slots a live buffer holds, one bit each.
static TAKEN: AtomicU64 = AtomicU64::new(0);

/// A scratch user buffer of whole pages, zeroed, unmapped on drop.
pub(crate) struct UserBuf {
    table: AddressSpace,
    slot: u64,
    base: u64,
    end: u64,
    len: usize,
}

impl UserBuf {
    /// Where the buffers go: below 4 GiB, so a 32-bit program memory holds
    /// the address, and clear of the suite's other fixed areas.
    const AREA: u64 = 0x3000_0000;
    /// Bytes one buffer's slot spans; a buffer is at most this long.
    const SLOT: u64 = 0x10_0000;
    /// Slots, one bit each of [`TAKEN`].
    const SLOTS: u64 = 64;

    /// `len` bytes (at least one page) of fresh user memory in the space this
    /// CPU runs.
    pub(crate) fn new(len: usize) -> Result<UserBuf, String> {
        let span = mem::layout::page_up(len.max(1) as u64).ok_or("no such length")?;
        check!(
            span <= Self::SLOT,
            "a {len}-byte user buffer is past a slot"
        );
        let slot = Self::claim()?;
        let base = Self::AREA + slot * Self::SLOT;
        let table = mem::active_space();
        // A page already there belongs to someone else (a case that leaked
        // one, a test task's mmap): refuse the slot rather than map over it,
        // so the cleanup below only ever tears down this call's own pages.
        if let Some(va) = (base..base + span)
            .step_by(PAGE_SIZE as usize)
            .find(|&va| crate::tests::leaves::leaf_at(table, va).is_some())
        {
            Self::release(slot);
            return Err(format!("user buffer slot {slot} already maps {va:#x}"));
        }
        if let Err(error) = process::map_range(table, base, base + span) {
            // Pages mapped before the failure have no VMA yet.
            mem::unmap_range(table, base, base + span);
            Self::release(slot);
            return Err(error.into());
        }
        Ok(UserBuf {
            table,
            slot,
            base,
            end: base + span,
            len,
        })
    }

    /// A free slot, now taken.
    fn claim() -> Result<u64, String> {
        let mut taken = TAKEN.load(Ordering::Relaxed);
        loop {
            let slot = u64::from((!taken).trailing_zeros());
            check!(
                slot < Self::SLOTS,
                "all {} user buffers are live",
                Self::SLOTS
            );
            match TAKEN.compare_exchange(
                taken,
                taken | 1 << slot,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => return Ok(slot),
                Err(now) => taken = now,
            }
        }
    }

    /// Give `slot` back.
    fn release(slot: u64) {
        TAKEN.fetch_and(!(1 << slot), Ordering::AcqRel);
    }

    /// A buffer holding `bytes`.
    pub(crate) fn with(bytes: &[u8]) -> Result<UserBuf, String> {
        let buffer = UserBuf::new(bytes.len())?;
        buffer.write(0, bytes)?;
        Ok(buffer)
    }

    /// The user address of the first byte, for a syscall argument.
    pub(crate) fn addr(&self) -> u64 {
        self.base
    }

    /// Copy `bytes` in at `offset`.
    pub(crate) fn write(&self, offset: usize, bytes: &[u8]) -> Result<(), String> {
        check!(
            offset
                .checked_add(bytes.len())
                .is_some_and(|end| end as u64 <= self.end - self.base),
            "a write of {} bytes at {offset} runs off the buffer",
            bytes.len()
        );
        crate::user_ptr::try_copy_to(self.base + offset as u64, bytes)
            .map_err(|_| format!("the user buffer at {:#x} refused a write", self.base))
    }

    /// Copy `len` bytes out from `offset`.
    pub(crate) fn read(&self, offset: usize, len: usize) -> Result<Vec<u8>, String> {
        check!(
            offset
                .checked_add(len)
                .is_some_and(|end| end as u64 <= self.end - self.base),
            "a read of {len} bytes at {offset} runs off the buffer"
        );
        let mut bytes = vec![0u8; len];
        crate::user_ptr::try_copy_from(self.base + offset as u64, &mut bytes)
            .map_err(|_| format!("the user buffer at {:#x} refused a read", self.base))?;
        Ok(bytes)
    }

    /// The whole buffer's bytes.
    pub(crate) fn bytes(&self) -> Result<Vec<u8>, String> {
        self.read(0, self.len)
    }
}

impl Drop for UserBuf {
    fn drop(&mut self) {
        mem::vma::remove(self.table, self.base, self.end);
        mem::unmap_range(self.table, self.base, self.end);
        Self::release(self.slot);
    }
}

/// Copy `bytes` to the user address `va` of the space this CPU runs (a
/// case's own scratch pages), as a program's store would land: through the
/// copy seam, never a raw pointer, which names the kernel's memory and not
/// the program's where the two differ (WebAssembly). A refused copy writes
/// nothing, which the case's own checks then see.
pub(crate) fn poke(va: u64, bytes: &[u8]) {
    let _ = crate::user_ptr::try_copy_to(va, bytes);
}

/// `len` bytes from the user address `va` (see [`poke`]); zeros where the
/// copy is refused.
pub(crate) fn peek(va: u64, len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len];
    let _ = crate::user_ptr::try_copy_from(va, &mut out);
    out
}

/// [`poke`] of 64-bit words.
pub(crate) fn poke_words(va: u64, words: &[u64]) {
    let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    poke(va, &bytes);
}

/// [`peek`] of `N` 64-bit words.
pub(crate) fn peek_words<const N: usize>(va: u64) -> [u64; N] {
    let bytes = peek(va, N * 8);
    core::array::from_fn(|index| {
        let mut word = [0u8; 8];
        word.copy_from_slice(&bytes[index * 8..index * 8 + 8]);
        u64::from_le_bytes(word)
    })
}
