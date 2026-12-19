//! The backend's two capabilities as the neutral kernel reads them
//! (docs/arch-abstraction-plan.md 5.4): `mem::ALIASED_MAPPINGS`, whether
//! one frame can be mapped twice, and `exec::HOST_THREADS`, whether each
//! task runs on a host thread of its own. Each case holds the kernel to
//! what it promises on either answer.

use crate::mem::aspace::Kind;
use crate::mem::vma::Prot;
use crate::mem::{self, AddressSpace, PhysAddr, PAGE_SIZE};
use crate::task::{self, PriorityClass};
use alloc::format;
use alloc::string::{String, ToString};
use core::sync::atomic::{AtomicBool, Ordering};

/// The two addresses one frame is mapped at.
const FIRST: u64 = 0x5100_0000;
const SECOND: u64 = FIRST + 16 * PAGE_SIZE;
/// Rounds of the soak.
const SOAK_ROUNDS: u32 = 20_000;

/// With aliased mappings, what is written through one mapping of a frame
/// reads back through the other; without, a fork (the kernel's one user of
/// them) is refused before it takes a slot or a frame.
pub fn aliased_mappings() -> Result<(), String> {
    if mem::ALIASED_MAPPINGS {
        alias_round(0x5eed_0001)
    } else {
        fork_refused()
    }
}

/// [`aliased_mappings`] many times over: no frame, slot or reference is
/// left behind.
pub fn aliased_mappings_soak() -> Result<(), String> {
    let before = mem::frame_stats().live();
    for round in 0..SOAK_ROUNDS {
        let outcome = if mem::ALIASED_MAPPINGS {
            alias_round(u64::from(round) ^ 0xa11a5)
        } else {
            fork_refused()
        };
        outcome.map_err(|error| format!("round {round}: {error}"))?;
    }
    let after = mem::frame_stats().live();
    check!(after == before, "{before} live frames became {after}");
    Ok(())
}

/// One frame mapped at [`FIRST`] and [`SECOND`] of a fresh space: a word
/// written at one is read at the other, through the copy seams.
fn alias_round(value: u64) -> Result<(), String> {
    let before = mem::frame_stats().live();
    let space = mem::new_user_table().ok_or("new_user_table failed")?;
    let result = map_twice(space).and_then(|()| {
        let kernel = mem::active_space();
        let seen = crate::arch::irq::without(|| {
            mem::switch_to(space);
            let wrote = crate::user_ptr::try_write::<u64>(FIRST, value);
            let read = crate::user_ptr::try_read::<u64>(SECOND);
            mem::switch_to(kernel);
            wrote.and(read)
        });
        match seen {
            Ok(got) if got == value => Ok(()),
            Ok(got) => Err(format!(
                "wrote {value:#x} at one mapping, read {got:#x} at the other"
            )),
            Err(_) => Err("a mapped page refused the copy".to_string()),
        }
    });
    mem::free_user_table(space);
    let after = mem::frame_stats().live();
    check!(after == before, "{before} live frames became {after}");
    result
}

/// Map one fresh frame at both addresses of `space` (the second mapping
/// holds a reference of its own, which the space's teardown drops).
fn map_twice(space: AddressSpace) -> Result<(), String> {
    let frame = mem::alloc_zeroed_frame().ok_or("no frame")?;
    if !mem::map_page_in(space, FIRST, leaf(frame)) {
        mem::free_frame(frame);
        return Err("could not map the first page".into());
    }
    check!(
        mem::share_frame(frame),
        "the frame took no second reference"
    );
    if !mem::map_page_in(space, SECOND, leaf(frame)) {
        mem::free_frame(frame);
        return Err("could not map the second page".into());
    }
    Ok(())
}

fn leaf(frame: PhysAddr) -> mem::aspace::Leaf {
    mem::user_leaf(frame, Prot::READ | Prot::WRITE, Kind::Anon)
}

/// A fork on a backend without aliased mappings: refused, and the task
/// table and the frames as they were.
fn fork_refused() -> Result<(), String> {
    task::register_kernel();
    task::harness::reset();
    task::harness::switch_current(task::KERNEL_TASK);
    let frames = mem::frame_stats().live();
    match task::spawn_fork() {
        Ok(child) => {
            task::harness::finish(child, 0);
            let _ = task::reap_child();
            return Err(format!("a fork made task {child}"));
        }
        Err(reason) => check!(reason.contains("copy-on-write"), "refused for {reason:?}"),
    }
    check!(task::reap_child().is_none(), "a refused fork left a child");
    let after = mem::frame_stats().live();
    check!(after == frames, "{frames} live frames became {after}");
    Ok(())
}

/// Set by [`waker`] if it ever runs on this CPU.
static WAKER_RAN: AtomicBool = AtomicBool::new(false);

extern "C" fn waker() -> ! {
    WAKER_RAN.store(true, Ordering::Relaxed);
    loop {
        crate::arch::irq::wait();
    }
}

/// With host threads, a preemption point never switches this CPU away,
/// even with a reschedule pending for a task that outranks the caller: the
/// host runs that task on its own thread. Without them the preemption
/// suite (`task_preempt_*`) holds the switch; this case checks only that a
/// wake of an outranking task asks for one.
///
/// Dormant half: no backend sets `HOST_THREADS` yet (every row says
/// false, WebAssembly's included, its one CPU baton), so today this case
/// checks only the reschedule request. The "never switches away" half
/// runs once WA4b (which folds in WA2d's parallel Workers) turns it on.
pub fn host_threads() -> Result<(), String> {
    task::register_kernel();
    task::harness::reset();
    task::harness::switch_current(task::KERNEL_TASK);
    WAKER_RAN.store(false, Ordering::Relaxed);
    let slot = task::kthread::spawn_kernel_thread("caps-waker", waker, PriorityClass::Realtime)
        .map_err(|error| format!("spawn: {error}"))?;
    // Parked, then woken: the wake is what asks for the CPU.
    task::block_task(slot, task::WaitKind::Sleep, None);
    task::wake_task(slot);
    let asked = task::resched_pending();
    let stayed = if crate::arch::exec::HOST_THREADS && asked {
        crate::arch::irq::without(task::preempt_point);
        Some(task::current() == task::KERNEL_TASK && !WAKER_RAN.load(Ordering::Relaxed))
    } else {
        None
    };
    task::harness::finish(slot, 0);
    let _ = task::reap_child();
    task::harness::reset();
    check!(
        asked,
        "a wake of a realtime thread asked no reschedule; the case went untested"
    );
    check!(
        stayed != Some(false),
        "a preemption point switched away on a backend with host threads"
    );
    Ok(())
}
