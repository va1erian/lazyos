//! `icontheme`: find an icon by its freedesktop name, the way the
//! [Icon Theme Specification] does (docs/icons.md, "Themed icons").
//!
//! An app, the shell or a script asks for `"document-save"` at 16 pixels and
//! scale 2 and gets back the path of the file that best fits: the theme the
//! user chose is searched first, then its parents (`Inherits`), then
//! `hicolor`; in each, a directory drawn for the exact size wins, else the
//! one closest to it. When no theme has the name, it is shortened at its
//! last dash (`document-save-as` -> `document-save` -> `document`), the
//! fallback the Icon Naming Specification describes.
//!
//! Only `.png` files are returned: LazyOS renders its themes to PNG at build
//! time (`tools/icons/breeze`) and decodes nothing else at run time.
//!
//! Everything here may be fed untrusted input (a name off the wire, a theme a
//! user installed in their home): [`valid_name`] refuses paths and huge
//! names, [`index`] keeps bounded lists, and inheritance is walked with a
//! visited set and a depth cap, so a theme that inherits from itself ends.
//!
//! [Icon Theme Specification]: https://specifications.freedesktop.org/icon-theme-spec/latest/

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;
#[cfg(feature = "std")]
extern crate std;

#[cfg(feature = "std")]
mod fs;
pub mod index;

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

pub use index::{Directory, Index, Kind};

#[cfg(feature = "std")]
pub use fs::FsSource;

/// The theme every lookup falls back to, per the specification.
pub const FALLBACK_THEME: &str = "hicolor";
/// The longest icon or theme name accepted.
pub const MAX_NAME_LEN: usize = 128;
/// Most themes one lookup walks (the chosen one, its ancestors, hicolor).
const MAX_THEMES: usize = 16;
/// The file extension returned.
const EXT: &str = ".png";

/// Where the theme files come from: the filesystem ([`FsSource`]) or, in
/// tests, a table.
pub trait Source {
    /// The text of the file at `path`, or `None` when it cannot be read.
    fn read_text(&self, path: &str) -> Option<String>;
    /// The file names in directory `path` (empty when it does not exist).
    fn list(&self, path: &str) -> Vec<String>;
}

/// Whether `name` is an icon or theme name: non-empty, at most
/// [`MAX_NAME_LEN`] bytes, and a single plain path component.
pub fn valid_name(name: &str) -> bool {
    name.len() <= MAX_NAME_LEN && !name.contains('/') && plain_relative(name)
}

/// A relative `/`-separated path of plain components (no `.`, `..`, empty
/// component or backslash).
pub(crate) fn plain_relative(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= MAX_NAME_LEN
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != ".." && !part.contains('\\'))
}

/// A lookup over the theme directories `bases` (searched in order, like
/// `$XDG_DATA_DIRS/icons`). It caches parsed indexes and directory listings,
/// so keep one per process and reuse it.
pub struct Lookup<S: Source> {
    source: S,
    bases: Vec<String>,
    indexes: BTreeMap<String, Option<Index>>,
    listings: BTreeMap<String, BTreeSet<String>>,
}

impl<S: Source> Lookup<S> {
    /// A lookup over `bases`, most preferred first.
    pub fn new(source: S, bases: Vec<String>) -> Self {
        Lookup {
            source,
            bases,
            indexes: BTreeMap::new(),
            listings: BTreeMap::new(),
        }
    }

    /// The best file for `name` at `size` x `scale` in `theme` (or its
    /// ancestors, or hicolor), falling back to ever shorter names; `None`
    /// when nothing matches or a name is invalid.
    pub fn find(&mut self, theme: &str, name: &str, size: u32, scale: u32) -> Option<String> {
        if !valid_name(name) || size == 0 || scale == 0 {
            return None;
        }
        let chain = self.chain(theme);
        let mut candidate = name;
        loop {
            for theme in &chain {
                if let Some(path) = self.lookup(theme, candidate, size, scale) {
                    return Some(path);
                }
            }
            candidate = &candidate[..candidate.rfind('-')?];
        }
    }

    /// [`Lookup::find`] for the first of `names` any theme has.
    pub fn find_first(
        &mut self,
        theme: &str,
        names: &[&str],
        size: u32,
        scale: u32,
    ) -> Option<String> {
        names
            .iter()
            .find_map(|name| self.find(theme, name, size, scale))
    }

    /// `theme`, its ancestors depth first in `Inherits` order, then hicolor:
    /// each once, at most [`MAX_THEMES`].
    fn chain(&mut self, theme: &str) -> Vec<String> {
        let mut order = Vec::new();
        let mut stack = Vec::from([theme.to_string()]);
        while let Some(next) = stack.pop() {
            if order.len() >= MAX_THEMES || order.contains(&next) || !valid_name(&next) {
                continue;
            }
            if let Some(index) = self.index(&next) {
                stack.extend(index.inherits.iter().rev().cloned());
            }
            order.push(next);
        }
        if !order.iter().any(|t| t == FALLBACK_THEME) {
            order.push(FALLBACK_THEME.to_string());
        }
        order
    }

    /// The parsed index of `theme`: from the first base that has one.
    fn index(&mut self, theme: &str) -> Option<&Index> {
        if !self.indexes.contains_key(theme) {
            let parsed = self.bases.iter().find_map(|base| {
                let text = self
                    .source
                    .read_text(&format!("{base}/{theme}/index.theme"))?;
                Some(index::parse(&text))
            });
            self.indexes.insert(theme.to_string(), parsed);
        }
        self.indexes.get(theme)?.as_ref()
    }

    /// `LookupIcon`: an exact-size match in `theme`, else its closest file.
    fn lookup(&mut self, theme: &str, name: &str, size: u32, scale: u32) -> Option<String> {
        let dirs = self.index(theme)?.directories.clone();
        let file = format!("{name}{EXT}");
        let mut closest: Option<(u32, String)> = None;
        for dir in &dirs {
            for base in self.bases.clone() {
                let folder = format!("{base}/{theme}/{}", dir.path);
                if !self.listing(&folder).contains(&file) {
                    continue;
                }
                let path = format!("{folder}/{file}");
                if dir.matches(size, scale) {
                    return Some(path);
                }
                let distance = dir.distance(size, scale);
                if closest.as_ref().is_none_or(|(best, _)| distance < *best) {
                    closest = Some((distance, path));
                }
            }
        }
        closest.map(|(_, path)| path)
    }

    /// The file names of `folder`, listed once.
    fn listing(&mut self, folder: &str) -> &BTreeSet<String> {
        if !self.listings.contains_key(folder) {
            let names = self.source.list(folder).into_iter().collect();
            self.listings.insert(folder.to_string(), names);
        }
        &self.listings[folder]
    }
}

#[cfg(test)]
mod tests;
