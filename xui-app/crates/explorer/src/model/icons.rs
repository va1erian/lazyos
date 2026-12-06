#![forbid(unsafe_code)]

//! Tile and row icons: what an entry is, the freedesktop icon that shows it
//! (docs/icon-themes.md), and the host's icon theme that draws it.
//!
//! The explorer names an icon (`folder`, `image-x-generic`, ...) and the host
//! turns the name into a picture through [`FileIcons`] (LazyOS: the
//! desktop's Breeze theme). A host that gives no icon theme (a headless test,
//! a target without one) gets a single-colour outline instead.

use std::ffi::OsStr;
use std::path::Path;
use std::rc::Rc;

use xui_core::icon::{IconRef, Lucide};

use super::entry::Entry;
use crate::platform::Kind;

/// Turns a freedesktop icon name into the picture the host draws for it. It
/// is called while painting, so it must answer at once (from a cache, with a
/// handle filled later if need be).
pub type FileIcons = Rc<dyn Fn(&'static str) -> IconRef>;

/// What an entry is, for picking an icon. The icon names and the outlines
/// share this classification, so the extension lists live once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FileClass {
    /// A directory.
    Folder,
    /// An image file.
    Image,
    /// An audio file.
    Music,
    /// A video file.
    Video,
    /// An archive.
    Archive,
    /// A PDF document.
    Pdf,
    /// A web page.
    Html,
    /// A source, script or config file.
    Code,
    /// Anything else.
    Document,
}

impl FileClass {
    /// Classifies `entry` by kind and, for a file, by its extension.
    pub(crate) fn of(entry: &Entry) -> FileClass {
        match entry.kind {
            Kind::Dir => FileClass::Folder,
            Kind::File | Kind::Symlink => FileClass::from_name(&entry.name),
        }
    }

    /// Classifies a file name by its (ASCII, case-insensitive) extension.
    fn from_name(name: &OsStr) -> FileClass {
        let Some(extension) = Path::new(name).extension().and_then(OsStr::to_str) else {
            return FileClass::Document;
        };
        match extension.to_ascii_lowercase().as_str() {
            "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "ico" | "svg" => FileClass::Image,
            "mp3" | "wav" | "flac" | "ogg" | "m4a" | "opus" | "mod" | "xm" | "s3m" | "it" => {
                FileClass::Music
            }
            "mp4" | "mkv" | "webm" | "avi" | "mov" | "m4v" => FileClass::Video,
            "zip" | "tar" | "gz" | "tgz" | "7z" | "rar" | "xz" | "bz2" | "zst" | "lzp" => {
                FileClass::Archive
            }
            "pdf" => FileClass::Pdf,
            "html" | "htm" | "xhtml" => FileClass::Html,
            "rs" | "py" | "js" | "ts" | "tsx" | "jsx" | "c" | "h" | "cpp" | "hpp" | "go"
            | "java" | "json" | "toml" | "yaml" | "yml" | "sh" | "ps1" | "bat" | "rhai" => {
                FileClass::Code
            }
            _ => FileClass::Document,
        }
    }

    /// The freedesktop icon name of the class (Icon Naming Specification:
    /// a place for a folder, generic MIME type icons for files).
    pub(crate) fn icon_name(self) -> &'static str {
        match self {
            FileClass::Folder => "folder",
            FileClass::Image => "image-x-generic",
            FileClass::Music => "audio-x-generic",
            FileClass::Video => "video-x-generic",
            FileClass::Archive => "application-x-archive",
            FileClass::Pdf => "application-pdf",
            FileClass::Html => "text-html",
            FileClass::Code => "text-x-script",
            FileClass::Document => "text-x-generic",
        }
    }

    /// The single-colour outline of the class, for a host with no theme.
    fn outline(self) -> Lucide {
        match self {
            FileClass::Folder => Lucide::Folder,
            FileClass::Image => Lucide::Image,
            FileClass::Archive => Lucide::Package,
            FileClass::Code | FileClass::Html => Lucide::FileCode,
            FileClass::Music | FileClass::Video | FileClass::Pdf | FileClass::Document => {
                Lucide::File
            }
        }
    }
}

/// The freedesktop icon name of an item named `name` of `kind`: what the
/// explorer shows it with, for a host drawing the same item elsewhere (the
/// desktop's icons).
pub fn icon_name(name: &OsStr, kind: Kind) -> &'static str {
    match kind {
        Kind::Dir => FileClass::Folder,
        Kind::File | Kind::Symlink => FileClass::from_name(name),
    }
    .icon_name()
}

/// The icon of `entry`: its class's themed icon from `themed`, else its
/// outline.
pub(crate) fn icon_ref(entry: &Entry, themed: Option<&FileIcons>) -> IconRef {
    let class = FileClass::of(entry);
    match themed {
        Some(themed) => themed(class.icon_name()),
        None => class.outline().into(),
    }
}

#[cfg(test)]
mod tests {

    /// Whether the Breeze tree the image ships has `name` (any context and
    /// size): a name it lacks would draw no icon.
    fn shipped(name: &str) -> bool {
        let root =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../assets/icons/breeze");
        let dirs = |dir: &std::path::Path| {
            std::fs::read_dir(dir)
                .into_iter()
                .flatten()
                .flatten()
                .map(|entry| entry.path())
                .collect::<Vec<_>>()
        };
        dirs(&root)
            .iter()
            .flat_map(|context| dirs(context))
            .any(|size| size.join(format!("{name}.png")).is_file())
    }

    #[test]
    fn every_class_icon_ships() {
        use FileClass::*;
        for class in [
            Folder, Image, Music, Video, Archive, Pdf, Html, Code, Document,
        ] {
            assert!(shipped(class.icon_name()), "{class:?}");
        }
    }
    use std::cell::RefCell;
    use std::ffi::OsString;

    use xui_core::icon::BitmapIcon;

    use super::*;

    fn entry(name: &str, kind: Kind) -> Entry {
        Entry::from_raw(crate::platform::RawEntry {
            name: OsString::from(name),
            meta: crate::platform::Meta::bare(std::path::Path::new(name), kind),
        })
    }

    fn class(name: &str) -> FileClass {
        FileClass::from_name(OsStr::new(name))
    }

    #[test]
    fn extensions_classify_case_insensitively() {
        assert_eq!(class("photo.PNG"), FileClass::Image);
        assert_eq!(class("clip.mp3"), FileClass::Music);
        assert_eq!(class("film.MKV"), FileClass::Video);
        assert_eq!(class("bundle.tar"), FileClass::Archive);
        assert_eq!(class("paper.pdf"), FileClass::Pdf);
        assert_eq!(class("index.html"), FileClass::Html);
        assert_eq!(class("main.RS"), FileClass::Code);
        assert_eq!(class("notes.txt"), FileClass::Document);
        assert_eq!(class("no-extension"), FileClass::Document);
    }

    #[test]
    fn a_directory_is_a_folder_and_a_symlink_is_classified_by_its_name() {
        assert_eq!(FileClass::of(&entry("docs", Kind::Dir)), FileClass::Folder);
        assert_eq!(
            FileClass::of(&entry("main.rs", Kind::Symlink)),
            FileClass::Code,
            "a symlink is classified by its own name"
        );
    }

    #[test]
    fn a_themed_host_is_asked_for_the_class_name() {
        let asked = Rc::new(RefCell::new(Vec::new()));
        let icon = BitmapIcon::empty();
        let themed: FileIcons = {
            let asked = Rc::clone(&asked);
            Rc::new(move |name| {
                asked.borrow_mut().push(name);
                IconRef::Bitmap(icon)
            })
        };
        assert_eq!(
            icon_ref(&entry("docs", Kind::Dir), Some(&themed)),
            IconRef::Bitmap(icon)
        );
        icon_ref(&entry("photo.png", Kind::File), Some(&themed));
        icon_ref(&entry("bundle.zip", Kind::File), Some(&themed));
        assert_eq!(
            *asked.borrow(),
            ["folder", "image-x-generic", "application-x-archive"]
        );
        icon.release();
    }

    #[test]
    fn a_host_without_a_theme_gets_outlines() {
        assert_eq!(
            icon_ref(&entry("docs", Kind::Dir), None),
            IconRef::Lucide(Lucide::Folder)
        );
        assert_eq!(
            icon_ref(&entry("photo.png", Kind::File), None),
            IconRef::Lucide(Lucide::Image)
        );
    }
}
