//! S3 and S14: this CPU's own state, and the hardware random source.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::arch::cpu;

/// `local()` is the area `area(id())` names, its index is `id()`, and both
/// stay put across a thousand reads with interrupts off.
pub fn local_is_area_of_id() -> Result<(), String> {
    for read in 0..1_000u32 {
        let id = cpu::id();
        check!((id as usize) < cpu::MAX_CPUS, "id {id} out of range");
        let local = cpu::local();
        let area = cpu::area(id as usize).ok_or("no area for this CPU's id")?;
        check!(
            core::ptr::eq(local, area),
            "read {read}: local() is not area({id})"
        );
        check!(
            local.index() == id,
            "area {id} says index {}",
            local.index()
        );
    }
    check!(
        cpu::id() == 0,
        "the suite runs on CPU {}, not the boot CPU",
        cpu::id()
    );
    Ok(())
}

/// A CPU without a generator answers `None` every time; one with it gives
/// words that are not all the same (sixty-four of them).
pub fn hw_random() -> Result<(), String> {
    let words: Vec<Option<u64>> = (0..64).map(|_| cpu::hw_random()).collect();
    let present = words.iter().filter(|w| w.is_some()).count();
    crate::trace::test!("arch_cpu_hw_random:INFO:words={present}/64");
    if present == 0 {
        return Ok(());
    }
    check!(
        present == 64,
        "the generator failed {} of 64 times",
        64 - present
    );
    let first = words[0];
    check!(
        words.iter().any(|w| *w != first),
        "sixty-four equal words: {first:?}"
    );
    Ok(())
}
