//! The x86-64 page-table entry: its bits, and how a neutral [`Leaf`] packs
//! into a 4 KiB leaf entry and back. The kernel's own requests ([`Kind`])
//! live in bits the CPU ignores (9, 10, 11 and 52).

use crate::mem::aspace::{Cache, Fault, Kind, Leaf, Prot};
use crate::mem::PhysAddr;

/// Entry is present (maps to a frame or a lower-level table).
pub const PRESENT: u64 = 1 << 0;
/// Entry allows writes.
pub const WRITABLE: u64 = 1 << 1;
/// Entry is accessible from ring 3.
pub const USER: u64 = 1 << 2;
/// Page-level write-through (PAT index bit 0).
pub const PWT: u64 = 1 << 3;
/// Page-level cache disable (PAT index bit 1); with [`PWT`] the power-on PAT
/// gives strong uncacheable.
pub const PCD: u64 = 1 << 4;
/// Set by the CPU on any access through the entry.
pub const ACCESSED: u64 = 1 << 5;
/// Set by the CPU on a store through a leaf.
pub const DIRTY: u64 = 1 << 6;
/// A huge-page leaf (2 MiB at PD level, 1 GiB at PDPT level) rather than a
/// pointer to the next table level.
pub const HUGE: u64 = 1 << 7;
/// PAT index bit 2 of a 4 KiB leaf (the same bit is [`HUGE`] one level up).
/// `mem::wc` programs PAT entry 7 as write-combining.
pub const PAT_4K: u64 = 1 << 7;
/// Software bit 9: a copy-on-write leaf ([`Kind::Cow`]).
pub const COW: u64 = 1 << 9;
/// Software bit 10: a leaf mapping device MMIO rather than an allocator
/// frame ([`Kind::Mmio`], issue #240).
pub const MMIO: u64 = 1 << 10;
/// Software bit 11: a leaf mapping a driver's DMA buffer ([`Kind::Dma`],
/// issue #241).
pub const DMA: u64 = 1 << 11;
/// Software bit 52: a leaf of a shared user mapping ([`Kind::Shared`]).
pub const SHARED: u64 = 1 << 52;
/// No-execute (requires `EFER.NXE`, which `mem::init` enables at boot).
pub const NX: u64 = 1 << 63;
/// The physical address (frame or next-level table) an entry names.
pub const ADDR: u64 = 0x000F_FFFF_FFFF_F000;

/// Bits the CPU keeps in a leaf for its own bookkeeping: a leaf replaced in
/// place keeps them.
const HARDWARE: u64 = ACCESSED | DIRTY;

/// The 4 KiB leaf entry for `leaf`.
pub fn encode(leaf: &Leaf) -> u64 {
    let mut entry = PRESENT | (leaf.frame.as_u64() & ADDR);
    if leaf.prot.write {
        entry |= WRITABLE;
    }
    if leaf.prot.user {
        entry |= USER;
    }
    if !leaf.prot.exec {
        entry |= NX;
    }
    entry |= match leaf.kind {
        Kind::Anon => 0,
        Kind::Cow => COW,
        Kind::Shared => SHARED,
        Kind::Mmio => MMIO,
        Kind::Dma => DMA,
    };
    entry
        | match leaf.cache {
            Cache::WriteBack => 0,
            Cache::Uncached => PCD | PWT,
            Cache::WriteCombining => PAT_4K | PCD | PWT,
        }
}

/// [`encode`] for a leaf replacing `old` in place: the CPU's accessed and
/// dirty bits stay.
pub fn encode_over(old: u64, leaf: &Leaf) -> u64 {
    encode(leaf) | (old & HARDWARE)
}

/// The leaf a present 4 KiB entry maps.
#[inline]
pub fn decode(entry: u64) -> Leaf {
    decode_at(entry, false)
}

/// The leaf a present entry maps; `huge` for a 2 MiB or 1 GiB leaf, whose
/// PAT bit sits at bit 12 and whose frame is aligned to its size.
#[inline]
pub fn decode_at(entry: u64, huge: bool) -> Leaf {
    let pat = if huge { 1 << 12 } else { PAT_4K };
    let kind = if entry & MMIO != 0 {
        Kind::Mmio
    } else if entry & DMA != 0 {
        Kind::Dma
    } else if entry & SHARED != 0 {
        Kind::Shared
    } else if entry & COW != 0 {
        Kind::Cow
    } else {
        Kind::Anon
    };
    let cache = match (entry & pat != 0, entry & (PCD | PWT)) {
        (true, bits) if bits == PCD | PWT => Cache::WriteCombining,
        (_, bits) if bits & PCD != 0 => Cache::Uncached,
        _ => Cache::WriteBack,
    };
    let frame = if huge {
        entry & ADDR & !0x1000
    } else {
        entry & ADDR
    };
    Leaf {
        frame: PhysAddr::new(frame),
        prot: Prot {
            write: entry & WRITABLE != 0,
            exec: entry & NX == 0,
            user: entry & USER != 0,
        },
        kind,
        cache,
    }
}

/// The page fault the error code `code` reports at `addr`.
pub fn fault(addr: u64, code: u64) -> Fault {
    Fault {
        addr,
        present: code & 1 != 0,
        write: code & 2 != 0,
        user: code & 4 != 0,
        exec: code & 16 != 0,
    }
}

/// The error code the CPU would push for `fault`.
#[cfg(lazyos_tests)]
pub fn code(fault: Fault) -> u64 {
    u64::from(fault.present)
        | u64::from(fault.write) << 1
        | u64::from(fault.user) << 2
        | u64::from(fault.exec) << 4
}
