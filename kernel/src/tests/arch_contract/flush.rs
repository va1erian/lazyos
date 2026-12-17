//! S6's TLB flush, `arch::aspace::flush(space, span, targets)`, with the
//! targets `mem::tlb` computes. A CPU that holds a translation must use the
//! new one once a flush that names it returns, whatever the span; one it
//! does not name is not interrupted. Run after the bring-up (beside the S13
//! cases), so with `-smp N` the other CPUs are online and are checked from
//! their side (`smp::run_on`); with one CPU only this CPU's half is.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::super::smp_tlb_suite::{
    acks, advanced_by, enter_and_read, online_aps, read_all, release, tag, user_leaf, VA,
};
use crate::arch::{aspace, cpu, smp};
use crate::mem::aspace::{Span, Targets};
use crate::mem::{self, tlb, AddressSpace, PhysAddr};

/// Rounds of the soak: flushes of every span, each acknowledged.
const SOAK_ROUNDS: u64 = 2_000;

/// Repoint `VA` in `space` at `frame` behind every TLB's back.
fn repoint(space: AddressSpace, frame: PhysAddr) -> Result<(), String> {
    aspace::set(space, VA, &user_leaf(frame)).ok_or("no leaf at VA")?;
    Ok(())
}

/// What this CPU reads at `VA` (it runs the scratch space then), through
/// the copy seam as a syscall would (0: the read was refused).
fn read_here() -> u64 {
    crate::user_ptr::try_read::<u64>(VA).unwrap_or(0)
}

/// The target set: this CPU always, never in `others`; the others empty
/// with one CPU online and naming every other online CPU otherwise.
pub fn targets_name_every_other_cpu() -> Result<(), String> {
    let space = mem::active_space();
    let targets = tlb::targets(space);
    let me = cpu::id();
    check!(targets.here, "{targets:?} leaves this CPU out");
    check!(
        targets.others & (1 << me) == 0,
        "{targets:?} names this CPU ({me}) among the others"
    );
    let aps: u64 = online_others().iter().fold(0, |mask, &i| mask | 1 << i);
    if smp::count() == 1 {
        check!(targets.others == 0, "{targets:?} with one CPU online");
    } else {
        check!(
            targets.others & aps == aps,
            "{targets:?} misses online CPUs {aps:#x}"
        );
    }
    check!(
        Targets::HERE.here && Targets::HERE.others == 0,
        "Targets::HERE is {:?}",
        Targets::HERE
    );
    Ok(())
}

/// The online CPUs but this one.
fn online_others() -> Vec<usize> {
    let me = cpu::id() as usize;
    online_aps().into_iter().filter(|&i| i != me).collect()
}

/// After a flush naming this CPU alone, this CPU reads through the new
/// translation, for one page and for everything; the others are not
/// interrupted.
pub fn here_drops_this_cpus_entry() -> Result<(), String> {
    let others = online_others();
    let space = mem::new_user_table().ok_or("new_user_table failed")?;
    let result = with_two_frames(space, |a, b| {
        let served = acks(&others);
        let before = mem::active_space();
        // Interrupts off: no task switch may take this CPU off `space`
        // between the reads.
        let local = crate::arch::irq::without(|| {
            mem::switch_to(space);
            let rounds = local_rounds(space, a, b);
            mem::switch_to(before);
            rounds
        });
        local.and_then(|()| advanced_by(&others, &served, 0, "a flush of this CPU alone"))
    });
    mem::free_user_table(space);
    result
}

/// Repoint `VA` from `a` to `b` and back, each change cured on this CPU by
/// a flush that names it alone (one page, then everything).
fn local_rounds(space: AddressSpace, a: PhysAddr, b: PhysAddr) -> Result<(), String> {
    check!(read_here() == 0xAAAA, "the first read missed");
    for (span, frame, want) in [(Span::page(VA), b, 0xBBBB), (Span::All, a, 0xAAAA)] {
        repoint(space, frame)?;
        aspace::flush(space, span, Targets::HERE);
        let seen = read_here();
        check!(
            seen == want,
            "{span:?}: read {seen:#x} through a flushed entry"
        );
    }
    Ok(())
}

/// Run `body` with two tagged frames (`0xAAAA`, `0xBBBB`), the first mapped
/// at `VA` in `space`; afterwards the frame the leaf no longer names is
/// freed (the teardown frees the other).
fn with_two_frames(
    space: AddressSpace,
    body: impl FnOnce(PhysAddr, PhysAddr) -> Result<(), String>,
) -> Result<(), String> {
    let a = mem::alloc_zeroed_frame().ok_or("no frame")?;
    let Some(b) = mem::alloc_zeroed_frame() else {
        mem::free_frame(a);
        return Err("no frame".into());
    };
    tag(a.as_u64(), 0xAAAA);
    tag(b.as_u64(), 0xBBBB);
    if !mem::map_page_in(space, VA, user_leaf(a)) {
        mem::free_frame(a);
        mem::free_frame(b);
        return Err("map_page_in failed".into());
    }
    let result = body(a, b);
    let leaf = aspace::leaf(space, VA).map(|leaf| leaf.frame);
    mem::free_frame(if leaf == Some(a) { b } else { a });
    result
}

/// After a flush naming the other CPUs, each of them reads through the new
/// translation and acknowledged it once, for every span (one page, a long
/// range the target drops whole, everything). Vacuous with one CPU.
pub fn others_drop_their_entries() -> Result<(), String> {
    let aps = online_others();
    if aps.is_empty() {
        return Ok(());
    }
    let space = mem::new_user_table().ok_or("new_user_table failed")?;
    let result = remote_rounds(&aps, space, 3);
    let released = release(&aps, space);
    result.and(released)
}

/// `rounds` repoints of `VA` in `space`, each cured on `aps` by a flush that
/// names them alone, cycling through the spans.
fn remote_rounds(aps: &[usize], space: AddressSpace, rounds: u64) -> Result<(), String> {
    with_two_frames(space, |a, b| {
        let first = enter_and_read(aps, space, VA)?;
        check!(first.iter().all(|&v| v == 0xAAAA), "first read {first:x?}");
        let targets = Targets {
            here: false,
            others: tlb::targets(space).others,
        };
        let spans = [
            Span::page(VA),
            Span::Pages { va: VA, pages: 100 },
            Span::All,
        ];
        for round in 0..rounds {
            let (frame, want) = if round % 2 == 0 {
                (b, 0xBBBB)
            } else {
                (a, 0xAAAA)
            };
            repoint(space, frame)?;
            let before = acks(aps);
            let span = spans[(round % 3) as usize];
            aspace::flush(space, span, targets);
            advanced_by(aps, &before, 1, "a flush of the others")?;
            let seen = read_all(aps, VA)?;
            check!(
                seen.iter().all(|&v| v == want),
                "round {round}, {span:?}: an AP read through a flushed entry: {seen:x?}"
            );
        }
        Ok(())
    })
}

/// Many flushes of every span on the other CPUs, each acknowledged and
/// each cured; with one CPU, many flushes of this CPU alone.
pub fn soak() -> Result<(), String> {
    let aps = online_others();
    if aps.is_empty() {
        let space = mem::active_space();
        for round in 0..SOAK_ROUNDS * 50 {
            let span = if round % 64 == 0 {
                Span::All
            } else {
                Span::page(0xE000_0000 + (round % 64) * mem::PAGE_SIZE)
            };
            aspace::flush(space, span, tlb::targets(space));
        }
        return Ok(());
    }
    let space = mem::new_user_table().ok_or("new_user_table failed")?;
    let result = remote_rounds(&aps, space, SOAK_ROUNDS);
    let released = release(&aps, space);
    result.and(released).map_err(|e| format!("soak: {e}"))
}
