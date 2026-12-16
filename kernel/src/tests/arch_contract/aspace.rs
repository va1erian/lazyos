//! S6, the address space handle: it names its root, carries a generation a
//! recycled root does not repeat, is what `active_space` returns after a
//! switch, and leaves no record behind when the space is freed.

use crate::mem::{self, AddressSpace, PAGE_SIZE};
use alloc::format;
use alloc::string::{String, ToString};

/// A user address the soaks map a page at.
const VA: u64 = 0x40_0000;
/// Spaces the registry soak builds and frees.
const SOAK_SPACES: u64 = 5_000;
/// Processes the fork soak starts and reaps.
const SOAK_FORKS: u64 = 200;

/// The handle's parts: a page-aligned root, the kernel's spaces at
/// generation 0, a program's at 1..=4095, and `raw` round trips.
pub fn handle_parts() -> Result<(), String> {
    let boot = mem::boot_space();
    check!(
        boot.generation() == 0,
        "boot space generation {}",
        boot.generation()
    );
    check!(
        boot.root() == mem::boot_table(),
        "boot space root {:?}",
        boot.root()
    );
    let space = mem::new_user_table().ok_or("new_user_table failed")?;
    let generation = space.generation();
    let aligned = space.root().as_u64() % PAGE_SIZE == 0;
    let round_trip = AddressSpace::from_raw(space.raw()) == space;
    mem::free_user_table(space);
    check!(
        (1..PAGE_SIZE).contains(&generation),
        "fresh generation {generation}"
    );
    check!(aligned, "root {:?} is not page-aligned", space.root());
    check!(round_trip, "{space:?} did not survive raw()");
    Ok(())
}

/// Spaces built one after another on whatever root the allocator hands
/// back never compare equal, even when the root repeats.
pub fn generations_differ_on_reuse() -> Result<(), String> {
    let mut last = mem::new_user_table().ok_or("new_user_table failed")?;
    mem::free_user_table(last);
    let mut repeats = 0;
    for round in 0..64 {
        let space = mem::new_user_table().ok_or("new_user_table failed")?;
        mem::free_user_table(space);
        check!(
            space != last,
            "round {round}: {space:?} equals its predecessor"
        );
        repeats += usize::from(space.root() == last.root());
        last = space;
    }
    // The frame allocator gives the freed frame back first: the case the
    // generation exists for must have come up.
    check!(
        repeats > 0,
        "no root was ever reused; the case went untested"
    );
    Ok(())
}

/// `active_space` returns the handle `switch_to` was given, generation and
/// all, and the boot space again after switching back.
pub fn switch_publishes_the_handle() -> Result<(), String> {
    let before = mem::active_space();
    let space = mem::new_user_table().ok_or("new_user_table failed")?;
    mem::switch_to(space);
    let seen = mem::active_space();
    mem::switch_to(before);
    let back = mem::active_space();
    mem::free_user_table(space);
    check!(seen == space, "switched to {space:?}, active is {seen:?}");
    check!(
        back == before,
        "switched back to {before:?}, active is {back:?}"
    );
    Ok(())
}

/// Thousands of spaces, each with a mapped page and a quota charge, built
/// and freed: no frame, VMA list or charge record outlives its space.
pub fn registry_soak() -> Result<(), String> {
    let mut baseline = None;
    for round in 0..=SOAK_SPACES {
        let space = mem::new_user_table().ok_or("new_user_table failed")?;
        crate::process::map_range(space, VA, VA + PAGE_SIZE).map_err(|e| e.to_string())?;
        crate::quota::charge_space(0, space, PAGE_SIZE).map_err(|e| format!("{e:?}"))?;
        mem::free_user_table(space);
        let now = counts();
        // Round 0 warms the heap and the registries' vectors.
        match baseline {
            None => baseline = Some(now),
            Some(base) => check!(now == base, "round {round}: {base:?} became {now:?}"),
        }
    }
    Ok(())
}

/// Processes forked and reaped from the kernel task (so each child is a fresh
/// space; `fork_failure_leaks_nothing` and the mem suite cover the copy): the
/// frames, VMA lists and quota records return to their size before.
pub fn fork_soak() -> Result<(), String> {
    crate::task::register_kernel();
    crate::task::harness::reset();
    crate::task::harness::switch_current(crate::task::KERNEL_TASK);
    let before = counts();
    for round in 0..SOAK_FORKS {
        let child = crate::task::spawn_fork().map_err(|e| e.to_string())?;
        let space = crate::task::harness::aspace(child).ok_or("no child space")?;
        crate::process::map_range(space, VA, VA + PAGE_SIZE).map_err(|e| e.to_string())?;
        crate::task::harness::finish(child, round);
        check!(
            crate::task::reap_child().map(|reaped| reaped.0) == Some(child),
            "round {round}: the child was not reaped"
        );
    }
    let after = counts();
    check!(after == before, "{before:?} became {after:?}");
    Ok(())
}

/// Live frames, VMA lists and quota charge records.
fn counts() -> (usize, usize, usize) {
    (
        mem::frame_stats().live(),
        mem::vma::space_count(),
        crate::quota::space_records(),
    )
}
