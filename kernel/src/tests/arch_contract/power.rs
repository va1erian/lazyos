//! The power seam (`platform::power`): the off plan is resolved without
//! touching the machine, says what it will do in one line, and says the
//! same thing every time it is resolved (the shutdown path resolves it
//! before the last log lines, and a plan that changed between the log and
//! the write would log a lie). Reset and power-off themselves end the
//! machine; `tools/shutdown/run.py` checks them on a booted image.

use crate::platform::power;
use alloc::format;
use alloc::string::String;

/// The plan has a non-empty description that is one line.
pub fn plan_describes_itself() -> Result<(), String> {
    let line = power::off_plan().describe();
    check!(!line.is_empty(), "the off plan describes itself as nothing");
    check!(
        !line.contains('\n'),
        "the off plan is more than one line: {line}"
    );
    crate::trace::test!("arch_power_plan_describes_itself:INFO:{line}");
    Ok(())
}

/// Resolving the plan many times gives the same plan every time.
pub fn soak() -> Result<(), String> {
    let first = power::off_plan().describe();
    for pass in 0..200 {
        let again = power::off_plan().describe();
        check!(again == first, "pass {pass}: {again} after {first}");
    }
    Ok(())
}
