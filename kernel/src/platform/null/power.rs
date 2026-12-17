//! The power seam, with no machine behind it.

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
        String::from("no power-off on the null machine")
    }
}

/// Reset the machine.
///
/// # Safety
///
/// As the PC's: only for an authorized reboot.
#[cfg_attr(lazyos_tests, allow(dead_code))]
pub unsafe fn reset() -> ! {
    loop {}
}

/// Turn the machine off.
///
/// # Safety
///
/// As [`reset`].
#[cfg_attr(lazyos_tests, allow(dead_code))]
pub unsafe fn power_off(_plan: OffPlan) -> ! {
    loop {}
}
