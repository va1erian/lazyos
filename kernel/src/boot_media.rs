//! Which firmware booted us: UEFI or legacy BIOS (docs/real-pc-boot-plan.md H0).
//!
//! The machine's loader reads it (`platform::handoff::Handoff::boot_media`;
//! on the PC, from the memory map's firmware-specific region kinds).
//!
//! [`record`] prints the `BOOT:MEDIA:<uefi|bios|unknown>` line once and keeps
//! the verdict for later readers ([`get`]).

use core::sync::atomic::{AtomicU8, Ordering};

/// The firmware the bootloader ran under.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Media {
    Uefi,
    Bios,
    Unknown,
}

impl Media {
    /// The marker word (`BOOT:MEDIA:<word>`).
    pub fn as_str(self) -> &'static str {
        match self {
            Media::Uefi => "uefi",
            Media::Bios => "bios",
            Media::Unknown => "unknown",
        }
    }

    fn from_u8(raw: u8) -> Media {
        match raw {
            1 => Media::Uefi,
            2 => Media::Bios,
            _ => Media::Unknown,
        }
    }

    fn to_u8(self) -> u8 {
        match self {
            Media::Uefi => 1,
            Media::Bios => 2,
            Media::Unknown => 0,
        }
    }
}

static MEDIA: AtomicU8 = AtomicU8::new(0);

/// Print `BOOT:MEDIA:<word>` for the loader's verdict and remember it.
pub fn record(media: Media) -> Media {
    MEDIA.store(media.to_u8(), Ordering::Relaxed);
    crate::trace::line!(tracefmt::Channel::Boot, "MEDIA:{}", media.as_str());
    media
}

/// The verdict [`record`] stored ([`Media::Unknown`] before it ran).
#[allow(dead_code)] // for hwreport and the on-screen boot log (H1)
pub fn get() -> Media {
    Media::from_u8(MEDIA.load(Ordering::Relaxed))
}
