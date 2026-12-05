//! The `index.theme` of each tree (freedesktop Icon Theme Specification).

use std::collections::BTreeSet;
use std::fmt::Write;

/// The trees `render` writes.
pub const THEMES: [&str; 3] = ["breeze", "breeze-dark", "hicolor"];

/// The directories hicolor declares: the specification's fallback theme
/// ships empty here, ready for application icons at the usual sizes.
const HICOLOR_DIRS: [&str; 6] = [
    "16x16/apps",
    "22x22/apps",
    "32x32/apps",
    "48x48/apps",
    "64x64/apps",
    "128x128/apps",
];

/// The `index.theme` text of `theme`, declaring `dirs` (`apps/16@2x`).
pub fn index(theme: &str, dirs: &BTreeSet<String>) -> String {
    let (name, comment, inherits) = match theme {
        "breeze" => ("Breeze", "Breeze by the KDE VDG", Some("hicolor")),
        "breeze-dark" => (
            "Breeze Dark",
            "Breeze Dark by the KDE VDG",
            Some("breeze,hicolor"),
        ),
        _ => ("Hicolor", "Fallback icon theme", None),
    };
    let declared: Vec<String> = if theme == "hicolor" {
        HICOLOR_DIRS.iter().map(|d| d.to_string()).collect()
    } else {
        dirs.iter().cloned().collect()
    };
    let (scaled, plain): (Vec<&String>, Vec<&String>) =
        declared.iter().partition(|dir| dir.contains('@'));
    let mut text = String::new();
    let _ = writeln!(
        text,
        "# Written by tools/icons/breeze (cargo run -- render); do not edit."
    );
    let _ = writeln!(text, "[Icon Theme]\nName={name}\nComment={comment}");
    if let Some(inherits) = inherits {
        let _ = writeln!(text, "Inherits={inherits}");
    }
    let _ = writeln!(text, "Directories={}", join(&plain));
    if !scaled.is_empty() {
        let _ = writeln!(text, "ScaledDirectories={}", join(&scaled));
    }
    for dir in &declared {
        let (size, scale) = size_and_scale(dir);
        let _ = write!(text, "\n[{dir}]\nSize={size}\n");
        if scale != 1 {
            let _ = writeln!(text, "Scale={scale}");
        }
        let _ = writeln!(text, "Context={}\nType=Fixed", context(dir));
    }
    text
}

fn join(dirs: &[&String]) -> String {
    dirs.iter()
        .map(|d| d.as_str())
        .collect::<Vec<_>>()
        .join(",")
}

/// `apps/16@2x` -> (16, 2); `48x48/apps` -> (48, 1).
fn size_and_scale(dir: &str) -> (u32, u32) {
    let size_part = dir
        .split('/')
        .find(|part| part.starts_with(|c: char| c.is_ascii_digit()))
        .unwrap_or("0");
    let (size, scale) = size_part.split_once('@').unwrap_or((size_part, "1x"));
    let size = size.split('x').next().unwrap_or("0").parse().unwrap_or(0);
    let scale = scale.trim_end_matches('x').parse().unwrap_or(1);
    (size, scale)
}

/// The specification's `Context` of a Breeze or hicolor directory.
fn context(dir: &str) -> &'static str {
    let kind = dir
        .split('/')
        .find(|part| !part.starts_with(|c: char| c.is_ascii_digit()))
        .unwrap_or("");
    match kind {
        "actions" => "Actions",
        "animations" => "Animations",
        "categories" => "Categories",
        "devices" => "Devices",
        "emblems" => "Emblems",
        "mimetypes" => "MimeTypes",
        "places" => "Places",
        "status" => "Status",
        // Breeze files its settings icons as applications.
        _ => "Applications",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_scales_parse() {
        assert_eq!(size_and_scale("apps/16@2x"), (16, 2));
        assert_eq!(size_and_scale("actions/22"), (22, 1));
        assert_eq!(size_and_scale("48x48/apps"), (48, 1));
    }

    #[test]
    fn scaled_directories_are_listed_apart() {
        let dirs: BTreeSet<String> = ["actions/16", "actions/16@2x"].map(str::to_owned).into();
        let text = index("breeze-dark", &dirs);
        assert!(text.contains("Inherits=breeze,hicolor"));
        assert!(text.contains("Directories=actions/16\n"));
        assert!(text.contains("ScaledDirectories=actions/16@2x\n"));
        assert!(text.contains("[actions/16@2x]\nSize=16\nScale=2\nContext=Actions\nType=Fixed"));
    }
}
