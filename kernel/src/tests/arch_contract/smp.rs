//! S13: the CPUs. Run after the bring-up (`smp_suite`'s first case), so with
//! `-smp N` the other CPUs are online; with one CPU the cases still hold.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use crate::arch::{cpu, smp};

/// The CPUs whose state says online, this one included.
fn online() -> Vec<usize> {
    (0..cpu::MAX_CPUS)
        .filter(|&i| cpu::area(i).is_some_and(|c| c.online.load(Ordering::Acquire)))
        .collect()
}

/// What a CPU reached through the seam reports of itself: its index, and
/// 1 << 32 when its own state says it is online.
fn whoami(_: u64) -> u64 {
    let me = cpu::local();
    u64::from(cpu::id()) | u64::from(me.online.load(Ordering::Acquire)) << 32
}

/// `count()` is the number of online CPUs, this one among them; each online
/// CPU's state carries its own index; an `ipi` to an index past the table is
/// dropped, whatever its kind.
pub fn count_matches_online() -> Result<(), String> {
    let online = online();
    check!(
        smp::count() == online.len(),
        "count() is {}, {} CPUs say online ({online:?})",
        smp::count(),
        online.len()
    );
    check!(
        online.contains(&(cpu::id() as usize)),
        "this CPU ({}) is not online",
        cpu::id()
    );
    for &i in &online {
        let index = cpu::area(i).map(|c| c.index());
        check!(index == Some(i as u32), "CPU {i} says index {index:?}");
    }
    smp::ipi(cpu::MAX_CPUS, smp::Ipi::Preempt);
    smp::ipi(usize::MAX, smp::Ipi::Report);
    crate::trace::test!("arch_smp_count_matches_online:INFO:cpus={}", online.len());
    Ok(())
}

/// Every other online CPU, asked 2000 times to run a job, runs it on itself
/// (its `id()` is the index asked for, and it sees itself online); the
/// count stays put throughout, and so does a spin's duty (`serve_pending`)
/// with nothing posted. With one CPU, 100,000 reads of the count.
pub fn soak() -> Result<(), String> {
    let count = smp::count();
    let others: Vec<usize> = online()
        .into_iter()
        .filter(|&i| i != cpu::id() as usize)
        .collect();
    let rounds = if others.is_empty() { 100_000 } else { 2000 };
    for round in 0..rounds {
        smp::serve_pending();
        check!(smp::count() == count, "round {round}: count moved");
        for &ap in &others {
            let answer = smp::run_on(ap, whoami, 0)
                .ok_or_else(|| format!("round {round}: CPU {ap} never ran the job"))?;
            check!(
                answer == ap as u64 | 1 << 32,
                "round {round}: the job for CPU {ap} answered {answer:#x}"
            );
        }
    }
    crate::trace::test!(
        "arch_smp_soak:INFO:cpus={count} rounds={rounds} others={}",
        others.len()
    );
    Ok(())
}
