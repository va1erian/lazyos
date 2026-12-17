//! The power seam on the page: turning off or resetting ends the run.

use alloc::string::String;

/// How this machine will power off.
pub struct OffPlan(());

/// Resolve the power-off.
pub fn off_plan() -> OffPlan {
    OffPlan(())
}

impl OffPlan {
    /// One log line for the plan.
    pub fn describe(&self) -> String {
        String::from("power-off ends the host's run")
    }
}

/// Reset the machine.
///
/// # Safety
///
/// As the PC's: only for an authorized reboot.
#[cfg_attr(lazyos_tests, allow(dead_code))]
pub unsafe fn reset() -> ! {
    super::host::finish(0);
    unreachable!("the host stops the Worker at exit")
}

/// Turn the machine off.
///
/// # Safety
///
/// As [`reset`].
#[cfg_attr(lazyos_tests, allow(dead_code))]
pub unsafe fn power_off(_plan: OffPlan) -> ! {
    super::host::finish(0);
    unreachable!("the host stops the Worker at exit")
}
