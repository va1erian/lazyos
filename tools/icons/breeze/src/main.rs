//! `breeze-render`: LazyOS's Breeze icons (docs/icons.md, "Themed icons").
//!
//! ```text
//! cargo run --manifest-path tools/icons/breeze/Cargo.toml -- vendor --from <breeze-icons checkout>
//! cargo run --manifest-path tools/icons/breeze/Cargo.toml -- render
//! ```
//!
//! `vendor` copies every Breeze size of each name in `tools/icons/names.txt`
//! into `vendor/breeze-icons/icons/<context>/<size>/` (following the
//! checkout's symlinks, which a Windows clone may leave as text stubs) with
//! the theme's licence files. `render` turns the vendored SVGs into the PNG
//! theme trees the image installs under `/system/share/icons`:
//! `assets/icons/breeze` (light), `assets/icons/breeze-dark` (the icons whose
//! colours follow the colour scheme, recoloured the way Breeze's own
//! `generate-symbolic-dark` does, inheriting the rest from `breeze`) and an
//! empty `assets/icons/hicolor`, the fallback theme the specification
//! requires. Each tree gets an `index.theme` listing the directories written.

mod dark;
mod render;
mod theme;
mod vendor;

use std::path::{Path, PathBuf};

/// The repository root: this crate sits at `tools/icons/breeze`.
fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .expect("tools/icons/breeze sits three levels below the root")
        .to_path_buf()
}

/// The names in `tools/icons/names.txt`, comments and blanks dropped.
fn names(root: &Path) -> Result<Vec<String>, String> {
    let path = root.join("tools/icons/names.txt");
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_owned)
        .collect())
}

fn main() {
    let root = repo_root();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let outcome = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["vendor", "--from", from] => names(&root)
            .and_then(|names| vendor::run(Path::new(from), &root.join(vendor::DIR), &names)),
        ["render"] => render::run(&root.join(vendor::DIR), &root.join(render::OUT)),
        _ => Err("usage: breeze-render vendor --from <breeze-icons checkout> | render".into()),
    };
    if let Err(why) = outcome {
        eprintln!("breeze-render: {why}");
        std::process::exit(1);
    }
}
