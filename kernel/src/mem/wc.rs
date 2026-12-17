//! Write-combining for the framebuffer (H1 of `docs/real-pc-boot-plan.md`):
//! the policy. The mechanism (on the PC, PAT entry 7) is
//! `arch::aspace::write_combine`.
//!
//! The bootloader maps the framebuffer with plain 4 KiB pages (write-back
//! page attributes), so its effective memory type is whatever the firmware
//! set for that range, and on most PCs a GPU aperture is uncached there. An
//! uncached store is one bus transaction per pixel write: a 1080p present is
//! about two million of them, which on real hardware is the difference
//! between a usable desktop and seconds per frame. Write-combining lets the
//! CPU batch the stores into full-line bursts.

/// The write-combining policy for a framebuffer mapped at `[va, va + len)`,
/// at boot and after a mode switch (`display::modeset`): remap it on bare
/// metal only, and say what happened on serial (`HW:FB:WC:...`).
///
/// A virtual GPU's framebuffer is ordinary host RAM that the guest already
/// reaches write-back; whether a guest memory type is honoured there depends
/// on the host (KVM on AMD honours it, KVM on Intel ignores it), and where it
/// is honoured every present stops going through the cache. So only bare
/// metal, where the firmware's uncached range is what WC is for, remaps.
pub fn apply_policy(va: u64, len: u64) {
    if crate::arch::cpu::under_hypervisor() {
        crate::serial_println!("HW:FB:WC:SKIPPED (hypervisor: the framebuffer is guest RAM)");
        return;
    }
    match crate::arch::aspace::write_combine(va, len) {
        Ok(pages) => crate::serial_println!("HW:FB:WC:{pages} pages write-combining"),
        Err(reason) => crate::serial_println!("HW:FB:WC:SKIPPED ({reason})"),
    }
}
