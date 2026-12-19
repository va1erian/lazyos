//! A task slot for cases that only park, wake, select and reap a task: a
//! kernel thread, so the case runs where `fork` cannot
//! (`mem::ALIASED_MAPPINGS` false, WebAssembly). Such a case used to fork
//! from the kernel task for its slot, and was skipped there for it.

use alloc::format;
use alloc::string::String;

use crate::task::{self, PriorityClass};

/// A new task in the caller's class (as a fork child inherits it) that the
/// case drives by hand (`task::harness`): parked on a queue, selected,
/// finished and reaped like a fork child. Should it be switched to (some
/// cases yield to the tasks they wake), it waits for interrupts in its
/// class until the case finishes it: ending itself instead would pull the
/// slot from under a case that still drives it.
pub fn task() -> Result<usize, String> {
    let class = task::priority(task::current()).unwrap_or(PriorityClass::Normal);
    task::kthread::spawn_kernel_thread("parked", wait_forever, class)
        .map_err(|error| format!("spawn: {error}"))
}

extern "C" fn wait_forever() -> ! {
    loop {
        crate::arch::irq::wait();
    }
}
