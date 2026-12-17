//! The PCI Express memory-mapped configuration table (signature `MCFG`;
//! PCI Firmware specification 3.2, section 4.1.2): where each segment's
//! enhanced configuration space (ECAM) lives. Each bus takes 1 MiB (32
//! devices of 8 functions of 4 KiB) from the entry's base, which is the
//! address of bus 0 even when the entry starts at a later bus.

use crate::list::List;
use crate::sdt::{Sdt, MAX_TABLE_LEN};
use crate::{Error, PhysExt, PhysMem};

/// Bytes of configuration space one bus takes.
pub const BUS_SPAN: u64 = 1 << 20;
/// Most allocation entries kept (a PC has one; a large server a handful).
pub const MAX_SEGMENTS: usize = 8;
/// Offset of the first allocation entry: the header and 8 reserved bytes.
const ENTRIES: u32 = 44;
/// Bytes of one allocation entry.
const ENTRY_LEN: u32 = 16;

/// One allocation entry: segment `segment`'s buses `start_bus..=end_bus`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Segment {
    /// Physical address of bus 0's configuration space (1 MiB aligned).
    pub base: u64,
    pub segment: u16,
    pub start_bus: u8,
    pub end_bus: u8,
}

impl Segment {
    /// The physical address of `bus`'s 1 MiB of configuration space, when
    /// this entry covers it.
    pub fn bus_base(&self, bus: u8) -> Option<u64> {
        (self.start_bus..=self.end_bus)
            .contains(&bus)
            .then(|| self.base + u64::from(bus) * BUS_SPAN)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mcfg {
    pub table: Sdt,
    /// The valid entries, in table order (those past [`MAX_SEGMENTS`] are
    /// counted in `segments.dropped()`).
    pub segments: List<Segment, MAX_SEGMENTS>,
    /// Entries refused (bus range reversed, base unaligned or wrapping).
    pub bad_entries: u16,
}

impl Mcfg {
    /// Validate and decode the MCFG table at `phys`.
    pub fn parse(mem: &dyn PhysMem, phys: u64) -> Result<Mcfg, Error> {
        let table = Sdt::load(mem, phys, Some(*b"MCFG"), MAX_TABLE_LEN)?;
        if table.length < ENTRIES || !(table.length - ENTRIES).is_multiple_of(ENTRY_LEN) {
            return Err(Error::BadLength);
        }
        let mut mcfg = Mcfg {
            table,
            segments: List::default(),
            bad_entries: 0,
        };
        // MAX_TABLE_LEN bounds the loop: at most 4093 entries.
        for index in 0..(table.length - ENTRIES) / ENTRY_LEN {
            let at = phys + u64::from(ENTRIES + index * ENTRY_LEN);
            match entry(mem, at)? {
                Some(segment) => {
                    mcfg.segments.push(segment);
                }
                None => mcfg.bad_entries = mcfg.bad_entries.saturating_add(1),
            }
        }
        Ok(mcfg)
    }

    /// The entry covering `bus` of segment 0, the only segment the kernel
    /// enumerates.
    pub fn segment0(&self, bus: u8) -> Option<&Segment> {
        self.segments
            .as_slice()
            .iter()
            .find(|s| s.segment == 0 && s.bus_base(bus).is_some())
    }
}

/// One allocation entry, or `None` when it describes no usable window.
fn entry(mem: &dyn PhysMem, at: u64) -> Result<Option<Segment>, Error> {
    let segment = Segment {
        base: mem.u64_at(at)?,
        segment: mem.u16_at(at + 8)?,
        start_bus: mem.u8_at(at + 10)?,
        end_bus: mem.u8_at(at + 11)?,
    };
    let end = u64::from(segment.end_bus) + 1;
    let usable = segment.start_bus <= segment.end_bus
        && segment.base != 0
        && segment.base.is_multiple_of(BUS_SPAN)
        && end
            .checked_mul(BUS_SPAN)
            .and_then(|span| segment.base.checked_add(span))
            .is_some();
    Ok(usable.then_some(segment))
}
