//! Parsing a theme's `index.theme` (the specification's "File Formats").
//!
//! The file comes from a theme anyone may install in their home, so the
//! parser is total: an unknown key is ignored, a bad number takes the
//! default, and at most [`MAX_DIRS`] directories and [`MAX_PARENTS`] parents
//! are kept however long the lists are.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Most directories one theme may declare (Breeze declares about 100).
pub const MAX_DIRS: usize = 512;
/// Most themes one theme may inherit from.
pub const MAX_PARENTS: usize = 8;

/// How a directory's icons may be scaled (the `Type` key).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Fixed,
    Scalable,
    Threshold,
}

/// One icon directory of a theme.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Directory {
    /// Relative to the theme's directory (`actions/16@2x`).
    pub path: String,
    pub size: u32,
    pub scale: u32,
    pub kind: Kind,
    pub min_size: u32,
    pub max_size: u32,
    pub threshold: u32,
}

impl Directory {
    /// `DirectoryMatchesSize`: whether the directory holds icons drawn for
    /// `size` at `scale`.
    pub fn matches(&self, size: u32, scale: u32) -> bool {
        if self.scale != scale {
            return false;
        }
        match self.kind {
            Kind::Fixed => self.size == size,
            Kind::Scalable => (self.min_size..=self.max_size).contains(&size),
            Kind::Threshold => {
                let low = self.size.saturating_sub(self.threshold);
                (low..=self.size.saturating_add(self.threshold)).contains(&size)
            }
        }
    }

    /// `DirectorySizeDistance`: how far, in device pixels, the directory's
    /// icons are from `size` at `scale` (0 when they match).
    pub fn distance(&self, size: u32, scale: u32) -> u32 {
        let want = size.saturating_mul(scale);
        let (low, high) = match self.kind {
            Kind::Fixed => (self.size, self.size),
            Kind::Scalable => (self.min_size, self.max_size),
            Kind::Threshold => (
                self.size.saturating_sub(self.threshold),
                self.size.saturating_add(self.threshold),
            ),
        };
        let (low, high) = (
            low.saturating_mul(self.scale),
            high.saturating_mul(self.scale),
        );
        if want < low {
            low - want
        } else {
            want.saturating_sub(high)
        }
    }
}

/// A parsed `index.theme`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Index {
    pub inherits: Vec<String>,
    pub directories: Vec<Directory>,
}

/// Parse `text`. Directories are kept in the order `Directories` then
/// `ScaledDirectories` list them; one without its own section takes the
/// defaults (`Size` 0 never matches, so it is dropped).
pub fn parse(text: &str) -> Index {
    let mut names: Vec<String> = Vec::new();
    let mut inherits = Vec::new();
    let mut sections: Vec<(String, Vec<(String, String)>)> = Vec::new();
    let mut current: Option<usize> = None;
    let mut in_header = false;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            in_header = name == "Icon Theme";
            current = (!in_header && names.iter().any(|n| n == name)).then(|| {
                sections.push((name.to_string(), Vec::new()));
                sections.len() - 1
            });
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        if in_header {
            match key {
                "Inherits" => inherits = list(value, MAX_PARENTS),
                "Directories" | "ScaledDirectories" => {
                    for dir in list(value, MAX_DIRS) {
                        if names.len() < MAX_DIRS && !names.contains(&dir) {
                            names.push(dir);
                        }
                    }
                }
                _ => {}
            }
        } else if let Some(at) = current {
            sections[at].1.push((key.to_string(), value.to_string()));
        }
    }
    let directories = names
        .into_iter()
        .filter_map(|name| {
            let keys = sections.iter().find(|(n, _)| *n == name).map(|(_, k)| k)?;
            directory(name, keys)
        })
        .collect();
    Index {
        inherits,
        directories,
    }
}

/// A comma-separated list of safe relative names, at most `max` of them.
fn list(value: &str, max: usize) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|item| crate::plain_relative(item))
        .take(max)
        .map(ToString::to_string)
        .collect()
}

/// A directory from its section's keys, or `None` without a usable `Size`.
fn directory(path: String, keys: &[(String, String)]) -> Option<Directory> {
    let get = |key: &str| {
        keys.iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    };
    let number = |key: &str| get(key).and_then(|v| v.parse::<u32>().ok());
    let size = number("Size").filter(|&s| s > 0)?;
    let kind = match get("Type") {
        Some("Fixed") => Kind::Fixed,
        Some("Scalable") => Kind::Scalable,
        _ => Kind::Threshold,
    };
    Some(Directory {
        path,
        size,
        scale: number("Scale").filter(|&s| s > 0).unwrap_or(1),
        kind,
        min_size: number("MinSize").unwrap_or(size),
        max_size: number("MaxSize").unwrap_or(size),
        threshold: number("Threshold").unwrap_or(2),
    })
}
