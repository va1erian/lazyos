//! S10, the interrupt controller (`platform::irq`): a line's mask reads back
//! what was written, lines past the controller read masked and ignore
//! writes, and the message for a vector is one fixed function of the
//! target and the vector.

use crate::platform::irq as chip;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Lines a case may toggle: a device's (not reserved), masked now, with no
/// kernel driver on it and nothing asserting it, so unmasking it for a
/// moment with interrupts off cannot leave a request behind.
fn quiet_lines() -> Vec<u8> {
    (0..chip::LINES)
        .filter(|&line| chip::RESERVED & (1 << line) == 0)
        .filter(|&line| chip::is_masked(line) && !chip::requested(line))
        .filter(|&line| !crate::dev::irq::has_kernel_handler(line))
        .collect()
}

/// Every quiet line unmasks and masks again, reading back each state.
pub fn mask_round_trips() -> Result<(), String> {
    let lines = quiet_lines();
    check!(!lines.is_empty(), "no quiet line to toggle");
    for &line in &lines {
        crate::arch::irq::without(|| {
            chip::set_masked(line, false);
            let open = !chip::is_masked(line);
            chip::set_masked(line, true);
            check!(open, "line {line} does not read back unmasked");
            check!(
                chip::is_masked(line),
                "line {line} does not read back masked"
            );
            Ok(())
        })?;
    }
    Ok(())
}

/// Lines past the controller read masked, never requested, never keep a
/// request, and a write to one changes nothing.
pub fn out_of_range() -> Result<(), String> {
    for line in [chip::LINES, chip::LINES + 1, u8::MAX] {
        chip::set_masked(line, false);
        check!(chip::is_masked(line), "line {line} reads unmasked");
        check!(!chip::requested(line), "line {line} reads requested");
        check!(
            !chip::masked_keeps_request(line),
            "line {line} keeps a request"
        );
    }
    Ok(())
}

/// The message target is the same on every call; with one, a vector's
/// message carries the vector, every vector goes to the same address, and
/// two vectors never share a message.
pub fn msi_message() -> Result<(), String> {
    let target = chip::msi_target();
    check!(
        chip::msi_target() == target,
        "the message target changed between calls"
    );
    let Some(target) = target else {
        crate::trace::test!("arch_intc_msi_message:INFO:no message interrupts; skipped");
        return Ok(());
    };
    let first = chip::msi_message(target, 0x40);
    for vector in 0x40..0x60u8 {
        let message = chip::msi_message(target, vector);
        check!(
            message == chip::msi_message(target, vector),
            "vector {vector:#x}: two calls disagree"
        );
        check!(
            message.data == u32::from(vector),
            "vector {vector:#x}: data {:#x}",
            message.data
        );
        check!(
            message.address == first.address,
            "vector {vector:#x}: address {:#x}, not {:#x}",
            message.address,
            first.address
        );
    }
    Ok(())
}

/// A hundred thousand mask writes over the quiet lines, each read back,
/// leave every line masked as it started.
pub fn soak() -> Result<(), String> {
    let lines = quiet_lines();
    check!(!lines.is_empty(), "no quiet line to toggle");
    crate::arch::irq::without(|| {
        for round in 0..100_000u32 {
            let line = lines[round as usize % lines.len()];
            let masked = round % 2 == 1;
            chip::set_masked(line, masked);
            check!(
                chip::is_masked(line) == masked,
                "round {round}: line {line} reads masked={}",
                !masked
            );
        }
        for &line in &lines {
            chip::set_masked(line, true);
        }
        Ok(())
    })?;
    let left: Vec<u8> = lines
        .iter()
        .copied()
        .filter(|&line| !chip::is_masked(line))
        .collect();
    check!(left.is_empty(), "lines left unmasked: {left:?}");
    Ok(())
}
