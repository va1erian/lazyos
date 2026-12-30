//! virtio-blk request path: chained multi-page requests (docs/filesystem-plan.md
//! F1). Runs against a 16 MiB scratch virtio disk that `tools/test/run.py`
//! attaches next to the boot disk (legacy interface); without one the tests
//! report a skip. `virtio_modern_suite` runs the same round trip on a second,
//! modern-only scratch disk.

use super::*;
use crate::block::{self, BlockDevice, SECTOR_SIZE};
use alloc::vec;

/// Capacity of the scratch disk the runner attaches (16 MiB).
pub(super) const SCRATCH_SECTORS: u64 = 32 * 1024;
/// The window the tests fill and verify: 8 MiB, starting at an odd sector.
const WINDOW_SECTORS: u64 = 16 * 1024;
const WINDOW_START: u64 = 3;
/// Request sizes in sectors, from one sector to 64 KiB + 1 sector.
const SIZES: [usize; 14] = [1, 2, 7, 8, 9, 15, 16, 17, 63, 64, 65, 127, 128, 129];

fn scratch(test: &str) -> Option<&'static dyn BlockDevice> {
    scratch_of(test, SCRATCH_SECTORS)
}

/// The scratch virtio disk of `sectors` sectors (never the boot disk), or a
/// logged skip.
pub(super) fn scratch_of(test: &str, sectors: u64) -> Option<&'static dyn BlockDevice> {
    let boot = block::boot_device().map(|device| device.name());
    let found = block::devices().into_iter().find(|device| {
        device.name().starts_with("virtio")
            && Some(device.name()) != boot
            && device.sector_count() == sectors
    });
    if found.is_none() {
        crate::trace::test!("{test}:INFO:no scratch virtio disk of {sectors} sectors; skipped");
    }
    found
}

/// The byte every position of the window holds: a function of the absolute
/// offset, so the test needs no reference buffer.
fn pattern(offset: u64) -> u8 {
    (offset.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 56) as u8 ^ (offset >> 9) as u8
}

fn fill(buf: &mut [u8], first_sector: u64) {
    for (index, byte) in buf.iter_mut().enumerate() {
        *byte = pattern(first_sector * SECTOR_SIZE as u64 + index as u64);
    }
}

/// Write 8 MiB as requests of every size at unaligned positions, then read it
/// back with a different size sequence and compare every byte.
pub fn virtio_roundtrip_unaligned() -> Result<(), String> {
    let Some(disk) = scratch("virtio_roundtrip_unaligned") else {
        return Ok(());
    };
    roundtrip("virtio_roundtrip_unaligned", disk, SCRATCH_SECTORS)
}

/// Sectors between two `PROGRESS` lines (2 MiB). A round trip that hangs
/// leaves the last one in the log, which says how far it got (issue #787).
const PROGRESS_SECTORS: u64 = 4096;

/// Prints a `PROGRESS` line each time a phase of test `name` has gone another
/// [`PROGRESS_SECTORS`] into the window.
struct Progress<'a> {
    name: &'a str,
    phase: &'a str,
    next: u64,
}

impl<'a> Progress<'a> {
    fn new(name: &'a str, phase: &'a str) -> Self {
        Progress {
            name,
            phase,
            next: 0,
        }
    }

    /// Called before the request at `lba`.
    fn at(&mut self, lba: u64) {
        let done = lba - WINDOW_START;
        if done >= self.next {
            crate::trace::test!(
                "{}:PROGRESS:{} {done}/{WINDOW_SECTORS} sectors",
                self.name,
                self.phase
            );
            self.next = done - done % PROGRESS_SECTORS + PROGRESS_SECTORS;
        }
    }
}

/// The round trip of test `name` on `disk`, a blank scratch disk of
/// `capacity` sectors.
pub(super) fn roundtrip(name: &str, disk: &dyn BlockDevice, capacity: u64) -> Result<(), String> {
    let end = WINDOW_START + WINDOW_SECTORS;
    let mut buf = vec![0u8; 129 * SECTOR_SIZE];

    let (mut lba, mut turn) = (WINDOW_START, 0usize);
    let mut writing = Progress::new(name, "write");
    while lba < end {
        writing.at(lba);
        let sectors = SIZES[turn % SIZES.len()].min((end - lba) as usize);
        let bytes = sectors * SECTOR_SIZE;
        fill(&mut buf[..bytes], lba);
        disk.write_sectors(lba, &buf[..bytes])
            .map_err(|e| format!("write {lba}+{sectors}: {e:?}"))?;
        lba += sectors as u64;
        turn += 1;
    }

    // Read back in a different rhythm so no request lines up with a write.
    let (mut lba, mut turn) = (WINDOW_START, 5usize);
    let mut reading = Progress::new(name, "read");
    while lba < end {
        reading.at(lba);
        let sectors = SIZES[turn % SIZES.len()].min((end - lba) as usize);
        let bytes = sectors * SECTOR_SIZE;
        buf[..bytes].fill(0xEE);
        disk.read_sectors(lba, &mut buf[..bytes])
            .map_err(|e| format!("read {lba}+{sectors}: {e:?}"))?;
        for (index, byte) in buf[..bytes].iter().enumerate() {
            let want = pattern(lba * SECTOR_SIZE as u64 + index as u64);
            check!(
                *byte == want,
                "lba {lba}+{sectors} byte {index}: {byte:#x}, want {want:#x}"
            );
        }
        lba += sectors as u64;
        turn += 1;
    }

    // Neither neighbour of the window was written.
    let mut edge = [0u8; SECTOR_SIZE];
    for lba in [0, WINDOW_START - 1, end] {
        disk.read_sectors(lba, &mut edge)
            .map_err(|e| format!("edge {lba}: {e:?}"))?;
        check!(
            edge.iter().all(|b| *b == 0),
            "sector {lba} outside the window was written"
        );
    }
    check!(
        disk.read_sectors(capacity, &mut edge).is_err(),
        "read past the end"
    );
    Ok(())
}

/// Sequential 64 KiB reads of the window, reported as KiB per giga-cycle. The `INFO` line is
/// what the PR compares before and after.
pub fn virtio_read_throughput() -> Result<(), String> {
    let Some(disk) = scratch("virtio_read_throughput") else {
        return Ok(());
    };
    let mut buf = vec![0u8; 128 * SECTOR_SIZE];
    let start = crate::boot_trace::tsc();
    let mut lba = WINDOW_START;
    while lba + 128 <= WINDOW_START + WINDOW_SECTORS {
        disk.read_sectors(lba, &mut buf)
            .map_err(|e| format!("read {lba}: {e:?}"))?;
        lba += 128;
    }
    let cycles = crate::boot_trace::tsc().wrapping_sub(start).max(1);
    let kib = (lba - WINDOW_START) * SECTOR_SIZE as u64 / 1024;
    // Tests run with interrupts off, so the tick counter does not move; the
    // TSC does. Cycles are host-relative, which is all a before/after needs.
    crate::trace::test!(
        "virtio_read_throughput:INFO:{} KiB/Gcycle",
        kib * 1_000_000_000 / cycles
    );
    Ok(())
}

/// Every slot's queue is one physical run: the device is given only its base.
fn virtio_queues_are_contiguous() -> Result<(), String> {
    for (index, (virt, len)) in block::virtio::queue_memory().enumerate() {
        check!(
            block::phys_run(virt, len).is_some(),
            "slot {index}'s queue at {virt:#x} is not one physical run"
        );
    }
    Ok(())
}

/// `phys_run` against the kernel image as the loader laid it out: 16 MiB of
/// pages around the queues, each two-page run accepted exactly when its
/// frames are adjacent, and an empty or wrapping one never.
fn virtio_phys_run_refuses_gaps() -> Result<(), String> {
    const PAGE: u64 = crate::mem::PAGE_SIZE;
    /// Pages looked at, half on either side.
    const SPAN: u64 = 1 << 12;
    let (virt, _) = block::virtio::queue_memory().next().ok_or("no slot")?;
    let first = virt.saturating_sub(SPAN / 2 * PAGE);
    let (mut runs, mut gaps) = (0u32, 0u32);
    for page in 0..SPAN {
        let at = first + page * PAGE;
        let next = at + PAGE;
        let (Some(low), Some(high)) = (block::virt_to_phys(at), block::virt_to_phys(next)) else {
            continue;
        };
        let adjacent = high.as_u64() == low.as_u64() + PAGE;
        // Two pages whole, and two bytes either side of the page boundary.
        for (start, len) in [(at, 2 * PAGE as usize), (next - 1, 2)] {
            check!(
                block::phys_run(start, len).is_some() == adjacent,
                "{len} bytes at {start:#x}: frames {low:?}, {high:?}"
            );
        }
        check!(
            block::phys_run(at, PAGE as usize) == Some(low),
            "one page at {at:#x} is always a run"
        );
        if adjacent {
            runs += 1;
        } else {
            gaps += 1;
        }
    }
    crate::trace::test!("virtio_phys_run_refuses_gaps:INFO:{runs} adjacent pages, {gaps} gaps");
    check!(runs > 0, "nothing mapped around {virt:#x}");
    check!(block::phys_run(virt, 0).is_none(), "an empty run");
    check!(
        block::phys_run(virt, usize::MAX).is_none(),
        "a wrapping run"
    );
    Ok(())
}

pub(super) const CASES: &[(&str, Test)] = &[
    ("virtio_queues_are_contiguous", virtio_queues_are_contiguous),
    ("virtio_phys_run_refuses_gaps", virtio_phys_run_refuses_gaps),
    ("virtio_roundtrip_unaligned", virtio_roundtrip_unaligned),
    ("virtio_read_throughput", virtio_read_throughput),
];
