//! `render`: the vendored SVGs as freedesktop PNG theme trees.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use resvg::{tiny_skia, usvg};

use crate::{dark, theme};

/// The theme trees' parent, relative to the repository root.
pub const OUT: &str = "assets/icons";

/// Sizes at or under this also get a `@2x` directory (a HiDPI desktop's
/// menus and title bars).
const MAX_SCALED: u32 = 32;
/// The size of the large directory full-colour icons get (a 2x desktop's
/// launchers and package icons).
const LARGE: u32 = 128;
/// The contexts whose icons are full-colour pictures worth a large size.
const LARGE_CONTEXTS: [&str; 6] = [
    "apps",
    "categories",
    "devices",
    "mimetypes",
    "places",
    "preferences",
];
/// The smallest source drawn again at [`LARGE`]. Categories and preferences
/// stop at 32 in Breeze but are full-colour there, and a package icon built
/// from one needs 128.
const LARGE_FROM: u32 = 32;

/// One PNG to write: theme, directory (`apps/16@2x`), name and pixel side.
struct Job {
    theme: &'static str,
    dir: String,
    name: String,
    side: u32,
    svg: String,
}

/// Render every vendored icon into `out/{breeze,breeze-dark,hicolor}`.
pub fn run(vendor: &Path, out: &Path) -> Result<(), String> {
    let sources = collect(&vendor.join("icons"))?;
    let jobs = plan(&sources);
    let mut written: BTreeMap<&str, BTreeSet<PathBuf>> = BTreeMap::new();
    let mut dirs: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    for job in &jobs {
        let png =
            rasterise(&job.svg, job.side).map_err(|e| format!("{}/{}: {e}", job.dir, job.name))?;
        let path = out
            .join(job.theme)
            .join(&job.dir)
            .join(format!("{}.png", job.name));
        write_if_changed(&path, &png)?;
        written.entry(job.theme).or_default().insert(path);
        dirs.entry(job.theme).or_default().insert(job.dir.clone());
    }
    for name in theme::THEMES {
        let root = out.join(name);
        let theme_dirs = dirs.remove(name).unwrap_or_default();
        let text = theme::index(name, &theme_dirs);
        write_if_changed(&root.join("index.theme"), text.as_bytes())?;
        prune(&root, written.get(name).unwrap_or(&BTreeSet::new()))?;
    }
    for licence in ["COPYING-ICONS", "COPYING.LIB"] {
        let bytes = std::fs::read(vendor.join(licence)).map_err(|e| format!("{licence}: {e}"))?;
        write_if_changed(&out.join("breeze").join(licence), &bytes)?;
    }
    println!("rendered {} PNG files into {}", jobs.len(), out.display());
    Ok(())
}

/// Every vendored SVG as `(context, size, name) -> text`.
fn collect(icons: &Path) -> Result<BTreeMap<(String, u32, String), String>, String> {
    let mut sources = BTreeMap::new();
    for context in read_names(icons)? {
        for size_dir in read_names(&icons.join(&context))? {
            let Ok(size) = size_dir.parse::<u32>() else {
                continue;
            };
            let dir = icons.join(&context).join(&size_dir);
            for file in read_names(&dir)? {
                let Some(name) = file.strip_suffix(".svg") else {
                    continue;
                };
                let svg = std::fs::read_to_string(dir.join(&file))
                    .map_err(|e| format!("{}/{file}: {e}", dir.display()))?;
                sources.insert((context.clone(), size, name.to_owned()), svg);
            }
        }
    }
    Ok(sources)
}

/// What to render: each source at its size and, when small, at twice it;
/// the largest full-colour source also at [`LARGE`]; each in `breeze`, and
/// in `breeze-dark` too when it follows the colour scheme.
fn plan(sources: &BTreeMap<(String, u32, String), String>) -> Vec<Job> {
    let mut largest: BTreeMap<(&str, &str), u32> = BTreeMap::new();
    for (context, size, name) in sources.keys() {
        let entry = largest.entry((context, name)).or_default();
        *entry = (*entry).max(*size);
    }
    let mut jobs = Vec::new();
    for ((context, size, name), svg) in sources {
        let mut targets = vec![(format!("{context}/{size}"), *size)];
        if *size <= MAX_SCALED {
            targets.push((format!("{context}/{size}@2x"), size * 2));
        }
        let biggest = largest[&(context.as_str(), name.as_str())] == *size;
        if biggest && *size >= LARGE_FROM && LARGE_CONTEXTS.contains(&context.as_str()) {
            targets.push((format!("{context}/{LARGE}"), LARGE));
        }
        let dark = dark::recolour(svg);
        for (dir, side) in targets {
            if let Some(dark) = &dark {
                jobs.push(job("breeze-dark", &dir, name, side, dark));
            }
            jobs.push(job("breeze", &dir, name, side, svg));
        }
    }
    jobs
}

fn job(theme: &'static str, dir: &str, name: &str, side: u32, svg: &str) -> Job {
    Job {
        theme,
        dir: dir.to_owned(),
        name: name.to_owned(),
        side,
        svg: svg.to_owned(),
    }
}

/// `svg` drawn to fill a `side` x `side` square, as PNG bytes.
fn rasterise(svg: &str, side: u32) -> Result<Vec<u8>, String> {
    let tree = usvg::Tree::from_str(svg, &usvg::Options::default()).map_err(|e| e.to_string())?;
    let mut pixmap = tiny_skia::Pixmap::new(side, side).ok_or("empty pixmap")?;
    let size = tree.size();
    let scale = side as f32 / size.width().max(size.height());
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    pixmap.encode_png().map_err(|e| e.to_string())
}

/// The entry names of `dir`, sorted.
fn read_names(dir: &Path) -> Result<Vec<String>, String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut names: Vec<String> = entries
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .collect();
    names.sort();
    Ok(names)
}

/// Write `bytes` to `path` unless it already holds them (an unchanged icon
/// keeps its timestamp, so the image build does not copy it again).
fn write_if_changed(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if std::fs::read(path).is_ok_and(|old| old == bytes) {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    std::fs::write(path, bytes).map_err(|e| format!("{}: {e}", path.display()))
}

/// Remove every PNG under `root` this run did not write (a name dropped
/// from the list), and the directories left empty.
fn prune(root: &Path, keep: &BTreeSet<PathBuf>) -> Result<(), String> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            prune(&path, keep)?;
            if std::fs::read_dir(&path).is_ok_and(|mut d| d.next().is_none()) {
                std::fs::remove_dir(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            }
        } else if path.extension().is_some_and(|e| e == "png") && !keep.contains(&path) {
            std::fs::remove_file(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        }
    }
    Ok(())
}
