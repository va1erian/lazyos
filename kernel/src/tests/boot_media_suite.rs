//! The firmware type the loader read (docs/real-pc-boot-plan.md H0). The
//! PC's reading of its loader's memory map is a backend mechanism, so its
//! cases live in `tests::x86::boot_media`; they run from this table.

use super::*;

pub(super) const CASES: &[(&str, Test)] = &[
    #[cfg(target_arch = "x86_64")]
    (
        "boot_media_detects_each_firmware",
        super::x86::boot_media::detects_each_firmware,
    ),
    #[cfg(target_arch = "x86_64")]
    (
        "boot_media_soak_random_maps",
        super::x86::boot_media::soak_random_maps,
    ),
];
