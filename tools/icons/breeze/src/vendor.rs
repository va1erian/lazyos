//! `vendor`: copy the named icons out of a breeze-icons checkout.

use std::path::{Path, PathBuf};

/// Where the vendored subset lives, relative to the repository root.
pub const DIR: &str = "vendor/breeze-icons";

/// The Breeze size directories LazyOS renders. 8, 12 and 24 px (the last is
/// generated upstream at build time) and 96/256 px add nothing a 2x
/// rendering of these does not.
pub const SIZES: [u32; 5] = [16, 22, 32, 48, 64];

/// The licence files copied beside the icons.
const LICENCES: [&str; 2] = ["COPYING-ICONS", "COPYING.LIB"];

/// The most symlink hops followed before a chain counts as a loop.
const MAX_HOPS: usize = 8;

/// Copy every Breeze size of each of `names` from the checkout `from` into
/// `out` (`out/icons/<context>/<size>/<name>.svg`), replacing what was there.
pub fn run(from: &Path, out: &Path, names: &[String]) -> Result<(), String> {
    let icons = from.join("icons");
    let contexts = list_dirs(&icons)?;
    let target = out.join("icons");
    if target.exists() {
        std::fs::remove_dir_all(&target).map_err(|e| format!("{}: {e}", target.display()))?;
    }
    let mut copied = 0;
    for name in names {
        let mut found = false;
        for context in &contexts {
            for size in SIZES {
                let dir = format!("{context}/{size}");
                let source = icons.join(&dir).join(format!("{name}.svg"));
                if !source.exists() {
                    continue;
                }
                let svg = resolve(&source)?;
                let dest = target.join(&dir);
                std::fs::create_dir_all(&dest).map_err(|e| format!("{}: {e}", dest.display()))?;
                let dest = dest.join(format!("{name}.svg"));
                std::fs::write(&dest, svg).map_err(|e| format!("{}: {e}", dest.display()))?;
                copied += 1;
                found = true;
            }
        }
        if !found {
            eprintln!("warning: Breeze has no icon named {name}");
        }
    }
    for licence in LICENCES {
        std::fs::copy(from.join(licence), out.join(licence))
            .map_err(|e| format!("{licence}: {e}"))?;
    }
    println!("vendored {copied} SVG files into {}", out.display());
    Ok(())
}

/// The names of the directories in `dir`, sorted.
fn list_dirs(dir: &Path) -> Result<Vec<String>, String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
        if entry.path().is_dir() {
            names.extend(entry.file_name().into_string().ok());
        }
    }
    names.sort();
    Ok(names)
}

/// The SVG bytes `path` names, following symlinks: real ones, and the
/// one-line text stubs holding the relative target that a checkout made
/// without symlink support leaves instead.
fn resolve(path: &Path) -> Result<Vec<u8>, String> {
    let mut current: PathBuf = path.to_path_buf();
    for _ in 0..MAX_HOPS {
        let bytes = std::fs::read(&current).map_err(|e| format!("{}: {e}", current.display()))?;
        match stub_target(&bytes) {
            None => return Ok(bytes),
            Some(target) => {
                let parent = current.parent().unwrap_or(Path::new("."));
                current = parent.join(target);
            }
        }
    }
    Err(format!("{}: symlink chain too long", path.display()))
}

/// The relative target of a symlink stub, or `None` for a real SVG.
fn stub_target(bytes: &[u8]) -> Option<&str> {
    let text = std::str::from_utf8(bytes).ok()?.trim();
    let plain = !text.is_empty() && text.len() < 256 && !text.contains(['<', '\n']);
    (plain && text.ends_with(".svg")).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::stub_target;

    #[test]
    fn stubs_are_told_from_svgs() {
        assert_eq!(stub_target(b"system-run.svg"), Some("system-run.svg"));
        assert_eq!(
            stub_target(b"../22/edit-copy.svg\n"),
            Some("../22/edit-copy.svg")
        );
        assert_eq!(stub_target(b"<svg xmlns=\"x\"/>"), None);
        assert_eq!(stub_target(b""), None);
        assert_eq!(stub_target(b"not an svg path"), None);
    }
}
