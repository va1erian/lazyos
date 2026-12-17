//! S6, the page-table backend through the `mem` API: a page mapped with a
//! leaf reads back as that leaf (every kind, memory type and protection),
//! `mprotect` and `munmap` change it, `fork`'s
//! copy shares it copy-on-write, and a copy that runs out of frames at any
//! point gives every frame back. The frame counts are the judge.

use crate::mem::aspace::{Cache, Kind, Leaf};
use crate::mem::vma::Prot;
use crate::mem::{self, AddressSpace, PhysAddr, PAGE_SIZE};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Where the cases map: an address with nothing else in its tables.
const BASE: u64 = 0x5000_0000;
/// Pages the fork cases spread over several page tables and directories.
const SPREAD: [u64; 6] = [0, 1, 512, 1024, 512 * 512, 512 * 512 + 3];
/// Map/query/protect/unmap rounds in the soak, four operations each: four
/// million operations (section 4 of the plan asks for millions; about 2.5 s
/// under TCG), forty million with `--soak` (`LAZYOS_SMP_SOAK=1`, the
/// suite's long soaks).
const SOAK_ROUNDS: u64 = if option_env!("LAZYOS_SMP_SOAK").is_some() {
    10_000_000
} else {
    1_000_000
};

fn query(space: AddressSpace, va: u64) -> Option<Leaf> {
    crate::arch::aspace::query(space, va).map(|mapped| mapped.leaf)
}

fn rw(frame: PhysAddr) -> Leaf {
    mem::user_leaf(frame, Prot::READ | Prot::WRITE, Kind::Anon)
}

/// Map a fresh zeroed frame at `va`, returning it.
fn map_fresh(space: AddressSpace, va: u64) -> Result<PhysAddr, String> {
    let frame = mem::alloc_zeroed_frame().ok_or("no frame")?;
    if !mem::map_page_in(space, va, rw(frame)) {
        mem::free_frame(frame);
        return Err(format!("could not map {va:#x}"));
    }
    Ok(frame)
}

/// One page through its whole life: map, query, protect, unmap.
pub fn map_query_protect_unmap() -> Result<(), String> {
    let space = mem::new_user_table().ok_or("new_user_table failed")?;
    let result = (|| {
        let frame = map_fresh(space, BASE)?;
        let leaf = query(space, BASE).ok_or("the mapped page is not there")?;
        check!(
            leaf == rw(frame),
            "read back {leaf:?}, mapped {:?}",
            rw(frame)
        );
        check!(
            mem::try_map_page_in(space, BASE, rw(frame)) == Err(mem::aspace::MapError::Present),
            "a second map over a present page was accepted"
        );
        mem::protect_range(space, BASE, BASE + PAGE_SIZE, Prot::READ);
        let leaf = query(space, BASE).ok_or("protect unmapped the page")?;
        check!(
            !leaf.prot.write && leaf.frame == frame && leaf.prot.user,
            "after PROT_READ: {leaf:?}"
        );
        check!(
            mem::unmap_range(space, BASE, BASE + PAGE_SIZE) == 1,
            "unmap did not clear one leaf"
        );
        check!(query(space, BASE).is_none(), "the page outlived unmap");
        check!(
            mem::frame_refcount(frame) == 0,
            "unmap did not free the frame"
        );
        Ok(())
    })();
    mem::free_user_table(space);
    result
}

/// Every leaf the kernel can ask for reads back as asked: each [`Kind`],
/// each [`Cache`] and every write/exec/user mix, set in place over one page
/// and read through both lookups. `set` hands back the leaf it replaced.
pub fn every_leaf_round_trips() -> Result<(), String> {
    let space = mem::new_user_table().ok_or("new_user_table failed")?;
    let result = (|| {
        let frame = map_fresh(space, BASE)?;
        let kinds = [Kind::Anon, Kind::Cow, Kind::Shared, Kind::Mmio, Kind::Dma];
        let caches = [Cache::WriteBack, Cache::Uncached, Cache::WriteCombining];
        let mut previous = rw(frame);
        for kind in kinds {
            for cache in caches {
                for bits in 0..8u8 {
                    let prot = mem::aspace::Prot {
                        write: bits & 1 != 0,
                        exec: bits & 2 != 0,
                        user: bits & 4 != 0,
                    };
                    let leaf = Leaf {
                        frame,
                        prot,
                        kind,
                        cache,
                    };
                    let old = crate::arch::aspace::set(space, BASE, &leaf);
                    check!(
                        old == Some(previous),
                        "set returned {old:?}, not {previous:?}"
                    );
                    let read = crate::arch::aspace::leaf(space, BASE);
                    check!(read == Some(leaf), "leaf() read {read:?} for {leaf:?}");
                    let queried = query(space, BASE);
                    check!(queried == Some(leaf), "query read {queried:?} for {leaf:?}");
                    previous = leaf;
                }
            }
        }
        // Cleared by hand: an Mmio or Dma leaf is never freed by a teardown.
        check!(
            crate::arch::aspace::clear(space, BASE) == Some(previous),
            "clear did not return the last leaf"
        );
        crate::mem::tlb::shootdown(space, BASE, 1);
        mem::free_frame(frame);
        Ok(())
    })();
    mem::free_user_table(space);
    result
}

/// `fork` shares every private page copy-on-write in both spaces.
pub fn fork_shares_cow() -> Result<(), String> {
    let parent = mem::new_user_table().ok_or("new_user_table failed")?;
    let result = (|| {
        let frames = SPREAD
            .iter()
            .map(|&page| map_fresh(parent, BASE + page * PAGE_SIZE))
            .collect::<Result<Vec<_>, _>>()?;
        let child = mem::clone_user_table(parent).ok_or("clone_user_table failed")?;
        let mut seen = Ok(());
        for (&page, &frame) in SPREAD.iter().zip(&frames) {
            let va = BASE + page * PAGE_SIZE;
            let (p, c) = (query(parent, va), query(child, va));
            let shared = |leaf: Option<Leaf>| {
                leaf.is_some_and(|l| l.frame == frame && l.kind == Kind::Cow && !l.prot.write)
            };
            if !shared(p) || !shared(c) || mem::frame_refcount(frame) != 2 {
                seen = Err(format!("{va:#x}: parent {p:?} child {c:?}"));
                break;
            }
        }
        mem::free_user_table(child);
        seen
    })();
    mem::free_user_table(parent);
    result
}

/// Frames taken out of the allocator, given back on drop.
struct Hoard(Vec<PhysAddr>);

impl Hoard {
    /// Take frames until `keep` are left free.
    fn leave(keep: usize) -> Hoard {
        let mut frames = Vec::with_capacity(mem::frame_stats().free);
        while mem::frame_stats().free > keep && frames.len() < frames.capacity() {
            match mem::alloc_frame() {
                Some(frame) => frames.push(frame),
                None => break,
            }
        }
        Hoard(frames)
    }
}

impl Drop for Hoard {
    fn drop(&mut self) {
        for frame in self.0.drain(..) {
            mem::free_frame(frame);
        }
    }
}

/// A `fork` that runs out of frames at every point of the copy (the root,
/// each directory, each table) fails cleanly: the parent keeps its pages
/// with one reference each and every frame comes back.
pub fn fork_failure_leaks_nothing() -> Result<(), String> {
    let parent = mem::new_user_table().ok_or("new_user_table failed")?;
    let result = (|| {
        let frames = SPREAD
            .iter()
            .map(|&page| map_fresh(parent, BASE + page * PAGE_SIZE))
            .collect::<Result<Vec<_>, _>>()?;
        // A first copy that succeeds, and a first hoard (its vector is a
        // large heap block), settle whatever the heap grows by.
        let child = mem::clone_user_table(parent).ok_or("clone_user_table failed")?;
        mem::free_user_table(child);
        drop(Hoard::leave(64));
        let mut failures = 0;
        for keep in 0..16 {
            let before = mem::frame_stats().free;
            let hoard = Hoard::leave(keep);
            let child = mem::clone_user_table(parent);
            if let Some(child) = child {
                mem::free_user_table(child);
            } else {
                failures += 1;
            }
            drop(hoard);
            let after = mem::frame_stats().free;
            check!(
                after == before,
                "keep {keep}: {before} frames free before, {after} after"
            );
            for &frame in &frames {
                check!(
                    mem::frame_refcount(frame) == 1,
                    "keep {keep}: a parent frame kept {} references",
                    mem::frame_refcount(frame)
                );
            }
        }
        check!(failures >= 4, "only {failures} copies ran out of frames");
        Ok(())
    })();
    mem::free_user_table(parent);
    result
}

/// Map, protect and unmap pages over and over: no frame leaks.
pub fn map_soak() -> Result<(), String> {
    let space = mem::new_user_table().ok_or("new_user_table failed")?;
    // The tables the first round builds stay with the space.
    let warm = (|| {
        let first = map_fresh(space, BASE)?;
        mem::unmap_range(space, BASE, BASE + PAGE_SIZE);
        check!(mem::frame_refcount(first) == 0, "the first frame leaked");
        Ok(())
    })();
    if let Err(error) = warm {
        mem::free_user_table(space);
        return Err(error);
    }
    let before = mem::frame_stats().free;
    // The counter, not the tick clock: interrupts are off for the whole run.
    let started = crate::arch::time::cycles();
    let result = (|| {
        for round in 0..SOAK_ROUNDS {
            let va = BASE + (round % 512) * PAGE_SIZE;
            map_fresh(space, va)?;
            let prot = if round % 2 == 0 {
                Prot::READ
            } else {
                Prot::READ | Prot::EXEC
            };
            mem::protect_range(space, va, va + PAGE_SIZE, prot);
            check!(
                query(space, va).is_some_and(|l| !l.prot.write),
                "round {round}: protect did not take"
            );
            check!(
                mem::unmap_range(space, va, va + PAGE_SIZE) == 1,
                "round {round}: unmap missed the page"
            );
        }
        Ok(())
    })();
    let after = mem::frame_stats().free;
    mem::free_user_table(space);
    result?;
    let cycles = crate::arch::time::cycles().wrapping_sub(started);
    let ms = crate::arch::time::cycles_to_ns(cycles).unwrap_or(0) / 1_000_000;
    crate::trace::test!(
        "arch_aspace_map_soak:INFO:operations={} ms={ms}",
        SOAK_ROUNDS * 4
    );
    check!(
        after == before,
        "{before} frames free before, {after} after"
    );
    Ok(())
}
