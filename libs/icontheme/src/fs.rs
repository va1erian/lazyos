//! The real filesystem as a [`Source`], and the system's search path.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use std::io::Read;

use crate::{Lookup, Source};

/// The largest `index.theme` read (Breeze's own is about 30 KiB).
const MAX_INDEX_BYTES: u64 = 256 * 1024;
/// Most names kept from one directory listing.
const MAX_LISTING: usize = 16 * 1024;

/// Reads theme files from the filesystem, with size caps.
#[derive(Clone, Copy, Debug, Default)]
pub struct FsSource;

impl Source for FsSource {
    fn read_text(&self, path: &str) -> Option<String> {
        let file = std::fs::File::open(path).ok()?;
        let mut text = String::new();
        file.take(MAX_INDEX_BYTES + 1)
            .read_to_string(&mut text)
            .ok()?;
        (text.len() as u64 <= MAX_INDEX_BYTES).then_some(text)
    }

    fn list(&self, path: &str) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(path) else {
            return Vec::new();
        };
        entries
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .take(MAX_LISTING)
            .collect()
    }
}

impl Lookup<FsSource> {
    /// The system's lookup: the user's own themes under `home` (when given)
    /// before the ones the image ships ([`fhs::share::ICONS`]).
    pub fn system(home: Option<&str>) -> Self {
        let mut bases = vec![];
        if let Some(home) = home.filter(|h| !h.is_empty()) {
            bases.push(format!(
                "{}/{}",
                home.trim_end_matches('/'),
                fhs::share::USER_ICONS_SUBDIR
            ));
        }
        bases.push(String::from(fhs::share::ICONS));
        Lookup::new(FsSource, bases)
    }
}
