//! Lookup against a table of files, and against the checked-in Breeze trees.

use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::index::{parse, Kind};
use crate::{valid_name, FsSource, Lookup, Source};

/// Files as `(path, text)`; a directory lists the files directly under it.
struct Table(Vec<(&'static str, &'static str)>);

impl Source for Table {
    fn read_text(&self, path: &str) -> Option<String> {
        self.0
            .iter()
            .find(|(p, _)| *p == path)
            .map(|(_, t)| t.to_string())
    }

    fn list(&self, path: &str) -> Vec<String> {
        let prefix = alloc::format!("{path}/");
        self.0
            .iter()
            .filter_map(|(p, _)| p.strip_prefix(&prefix))
            .filter(|rest| !rest.contains('/'))
            .map(ToString::to_string)
            .collect()
    }
}

const LIGHT: &str = "[Icon Theme]\nInherits=hicolor\nDirectories=a/16,a/22\nScaledDirectories=a/16@2x\n\
[a/16]\nSize=16\nType=Fixed\n[a/22]\nSize=22\nType=Fixed\n[a/16@2x]\nSize=16\nScale=2\nType=Fixed\n";
const DARK: &str =
    "[Icon Theme]\nInherits=light,hicolor\nDirectories=a/16\n[a/16]\nSize=16\nType=Fixed\n";
const HICOLOR: &str =
    "[Icon Theme]\nDirectories=48x48/apps\n[48x48/apps]\nSize=48\nType=Threshold\n";

fn table() -> Lookup<Table> {
    let files = vec![
        ("/i/light/index.theme", LIGHT),
        ("/i/dark/index.theme", DARK),
        ("/i/hicolor/index.theme", HICOLOR),
        ("/i/light/a/16/save.png", ""),
        ("/i/light/a/22/save.png", ""),
        ("/i/light/a/16@2x/save.png", ""),
        ("/i/light/a/22/document.png", ""),
        ("/i/dark/a/16/save.png", ""),
        ("/i/hicolor/48x48/apps/app.png", ""),
        ("/h/light/a/16/save.png", ""),
    ];
    Lookup::new(Table(files), vec!["/h".into(), "/i".into()])
}

#[test]
fn an_exact_size_and_scale_wins() {
    let mut lookup = table();
    assert_eq!(
        lookup.find("light", "save", 22, 1).as_deref(),
        Some("/i/light/a/22/save.png")
    );
    assert_eq!(
        lookup.find("light", "save", 16, 2).as_deref(),
        Some("/i/light/a/16@2x/save.png")
    );
}

#[test]
fn a_file_in_an_earlier_base_overrides_the_system_one() {
    // /h (a user's ~/.local/share/icons) has no index of its own: the
    // theme's directories come from /i, its files from either.
    let mut lookup = table();
    assert_eq!(
        lookup.find("light", "save", 16, 1).as_deref(),
        Some("/h/light/a/16/save.png")
    );
}

#[test]
fn otherwise_the_closest_size_is_taken() {
    let mut lookup = Lookup::new(table().source, vec!["/i".into()]);
    assert_eq!(
        lookup.find("light", "save", 32, 1).as_deref(),
        Some("/i/light/a/16@2x/save.png")
    );
    assert_eq!(
        lookup.find("light", "save", 20, 1).as_deref(),
        Some("/i/light/a/22/save.png")
    );
}

#[test]
fn parents_and_hicolor_fill_in() {
    let mut lookup = Lookup::new(table().source, vec!["/i".into()]);
    assert_eq!(
        lookup.find("dark", "save", 16, 1).as_deref(),
        Some("/i/dark/a/16/save.png")
    );
    assert_eq!(
        lookup.find("dark", "save", 22, 1).as_deref(),
        Some("/i/dark/a/16/save.png")
    );
    assert_eq!(
        lookup.find("dark", "app", 48, 1).as_deref(),
        Some("/i/hicolor/48x48/apps/app.png")
    );
    assert_eq!(
        lookup.find("nonexistent", "app", 50, 1).as_deref(),
        Some("/i/hicolor/48x48/apps/app.png")
    );
}

#[test]
fn names_shorten_at_dashes() {
    let mut lookup = Lookup::new(table().source, vec!["/i".into()]);
    assert_eq!(
        lookup.find("light", "document-save-as", 22, 1).as_deref(),
        Some("/i/light/a/22/document.png")
    );
    assert_eq!(lookup.find("light", "missing", 22, 1), None);
    assert_eq!(
        lookup
            .find_first("light", &["nothing", "save"], 22, 1)
            .as_deref(),
        Some("/i/light/a/22/save.png")
    );
}

#[test]
fn hostile_names_and_cycles_are_refused() {
    for bad in ["", "../save", "a/b", ".", "..", "x\\y"] {
        assert!(!valid_name(bad), "{bad}");
    }
    assert!(!valid_name(&"a".repeat(129)));
    let cyclic = "[Icon Theme]\nInherits=loop\nDirectories=d\n[d]\nSize=16\n";
    let files = vec![("/i/loop/index.theme", cyclic), ("/i/loop/d/x.png", "")];
    let mut lookup = Lookup::new(Table(files), vec!["/i".into()]);
    assert_eq!(
        lookup.find("loop", "x", 16, 1).as_deref(),
        Some("/i/loop/d/x.png")
    );
    assert_eq!(lookup.find("loop", "y", 16, 1), None);
    assert_eq!(lookup.find("loop", "x", 0, 1), None);
}

#[test]
fn index_keys_take_the_specification_defaults() {
    let index = parse(
        "[Icon Theme]\nDirectories=t,s,bad/../x,z\n[t]\nSize=24\n[s]\nSize=32\nType=Scalable\nMinSize=8\nMaxSize=512\n[z]\nSize=nope\n",
    );
    assert_eq!(index.directories.len(), 2);
    let t = &index.directories[0];
    assert_eq!((t.kind, t.threshold, t.scale), (Kind::Threshold, 2, 1));
    assert!(t.matches(22, 1) && t.matches(26, 1) && !t.matches(27, 1));
    assert_eq!(t.distance(30, 1), 4);
    let s = &index.directories[1];
    assert!(s.matches(500, 1) && !s.matches(500, 2));
    assert_eq!(s.distance(4, 1), 4);
}

#[test]
fn the_shipped_breeze_trees_resolve() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/icons");
    let mut lookup = Lookup::new(FsSource, vec![root.into()]);
    let found = |l: &mut Lookup<FsSource>, theme, name, size, scale| {
        let path = l.find(theme, name, size, scale).unwrap_or_default();
        path.strip_prefix(root).unwrap_or(&path).to_string()
    };
    assert_eq!(
        found(&mut lookup, "breeze", "document-save", 16, 1),
        "/breeze/actions/16/document-save.png"
    );
    assert_eq!(
        found(&mut lookup, "breeze", "document-save", 16, 2),
        "/breeze/actions/16@2x/document-save.png"
    );
    assert_eq!(
        found(&mut lookup, "breeze-dark", "document-save", 22, 1),
        "/breeze-dark/actions/22/document-save.png"
    );
    // Full-colour icons are only in the light tree; dark inherits them.
    assert_eq!(
        found(&mut lookup, "breeze-dark", "utilities-terminal", 48, 1),
        "/breeze/apps/48/utilities-terminal.png"
    );
    assert_eq!(
        found(&mut lookup, "breeze", "accessories-calculator", 128, 1),
        "/breeze/apps/128/accessories-calculator.png"
    );
    assert_eq!(
        found(&mut lookup, "breeze", "system-shutdown-now", 22, 1),
        "/breeze/actions/22/system-shutdown.png"
    );
}
