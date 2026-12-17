//! The `manifest.toml` document.
//!
//! Parsing is deliberately strict (`#[serde(deny_unknown_fields)]`) so a typo
//! is an error rather than a silently ignored field. The types here only carry
//! the document; semantic rules live in [`crate::validate`], which returns
//! every problem instead of stopping at the first.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use serde::Deserialize;

use crate::error::{ManifestError, Problem};
use crate::version::Version;

/// The parsed manifest.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub app: App,
    pub entry: Entry,
    #[serde(default)]
    pub mime: Vec<MimeHandler>,
    #[serde(default)]
    pub permissions: Permissions,
    /// `[processes.<name>]`: helper programs the app starts, each run under a
    /// label of its own that holds no more than the app's ([`Process`]).
    #[serde(default)]
    pub processes: BTreeMap<String, Process>,
}

/// `[app]`: identity and display metadata.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct App {
    pub name: String,
    pub system_name: String,
    pub author: String,
    pub version: String,
    /// The CPU the package's programs are built for (`x86_64`, `aarch64`,
    /// `wasm32`: the target table's names). Read it through [`App::arch`],
    /// which gives an absent one its meaning ([`crate::arch::UNNAMED`]).
    #[serde(default)]
    pub arch: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    /// The menu group: one of [`Category::ALL`]'s names. Absent means
    /// [`Category::Accessories`]; read it through [`App::category`].
    #[serde(default)]
    pub category: Option<String>,
    /// The package class: `developer-tool` ([`devtool::KIND`]), or absent (or
    /// `application`) for an ordinary application. Read it through [`App::kind`].
    #[serde(default)]
    pub kind: Option<String>,
    /// `shell = true`: the tool is the user's shell, so what runs under its
    /// label acts as the session's owner towards `pkgd` and `init`
    /// (`docs/devtool-packages-plan.md`, "T-later: Terminal"). Only a
    /// `developer-tool` may say it, and only a core package (one the image
    /// ships) is ever recorded with it. Read it through [`Manifest::is_shell`].
    #[serde(default)]
    pub shell: Option<bool>,
}

/// What kind of package this is (`[app] kind`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    /// An ordinary application: default-deny, exactly the permissions it lists.
    #[default]
    Application,
    /// A developer tool (`docs/devtool-packages-plan.md`): default-allow minus
    /// a reviewed deny list, under the label `tool:<system_name>`.
    DeveloperTool,
}

impl Kind {
    /// The spelling of an application in a manifest that names it; an absent
    /// `kind` means the same.
    pub const APPLICATION: &'static str = "application";

    /// The class spelled `name`, exactly.
    pub fn parse(name: &str) -> Option<Kind> {
        match name {
            Kind::APPLICATION => Some(Kind::Application),
            devtool::KIND => Some(Kind::DeveloperTool),
            _ => None,
        }
    }
}

impl Manifest {
    /// Whether the package is a developer tool.
    pub fn is_developer_tool(&self) -> bool {
        self.app.kind() == Kind::DeveloperTool
    }

    /// Whether the package asks to be the user's shell: a developer tool with
    /// `shell = true`. A request only; `pkgd` honours it for a core package.
    pub fn is_shell(&self) -> bool {
        self.is_developer_tool() && self.app.shell == Some(true)
    }
}

impl App {
    /// The package class. A validated manifest names a known one; an absent
    /// (or, in an unvalidated manifest, unknown) one is an application.
    pub fn kind(&self) -> Kind {
        self.kind
            .as_deref()
            .and_then(Kind::parse)
            .unwrap_or_default()
    }

    /// The menu category. A validated manifest always names a known one; an
    /// absent (or, in an unvalidated manifest, unknown) one is the default.
    pub fn category(&self) -> Category {
        self.category
            .as_deref()
            .and_then(Category::parse)
            .unwrap_or_default()
    }

    /// The CPU the package is built for; an absent `arch` is
    /// [`crate::arch::UNNAMED`].
    pub fn arch(&self) -> &str {
        self.arch.as_deref().unwrap_or(crate::arch::UNNAMED)
    }

    /// `version` as a [`Version`]; `None` only for an unvalidated manifest.
    pub fn parsed_version(&self) -> Option<Version> {
        Version::parse(&self.version).ok()
    }
}

/// The menu group an app is listed under (`[app] category`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Category {
    #[default]
    Accessories,
    Development,
    Games,
    Graphics,
    Internet,
    Office,
    System,
    Utilities,
}

impl Category {
    /// Every category, in menu order.
    pub const ALL: [Category; 8] = [
        Category::Accessories,
        Category::Development,
        Category::Games,
        Category::Graphics,
        Category::Internet,
        Category::Office,
        Category::System,
        Category::Utilities,
    ];

    /// The manifest spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Category::Accessories => "accessories",
            Category::Development => "development",
            Category::Games => "games",
            Category::Graphics => "graphics",
            Category::Internet => "internet",
            Category::Office => "office",
            Category::System => "system",
            Category::Utilities => "utilities",
        }
    }

    /// The category spelled `name`, exactly (lowercase).
    pub fn parse(name: &str) -> Option<Category> {
        Category::ALL.into_iter().find(|c| c.as_str() == name)
    }
}

/// `[entry]`: the program to run.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub binary: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// The program's ABI: `native` (the default, a LazyOS program), `linux`
    /// (a static musl program the Linux ABI personality runs), or `lazyvm` (a
    /// jar that LazyVM's shared `lazyvm-ui` runs, docs/agents/lazyvm.md). An
    /// ELF header cannot tell the first two apart, so the package says which
    /// one it is.
    #[serde(default)]
    pub abi: Option<String>,
    /// Start the app when the user logs in. For a user package this is shown
    /// at consent and honoured only after it.
    #[serde(default)]
    pub autostart: bool,
    /// The app may run with no window, runs once per session and always has
    /// an icon in the taskbar (docs/tray-plan.md §5). It implies the
    /// permissions a resident app needs (`pkgstore::resident`), which the
    /// consent screen lists like any other.
    #[serde(default)]
    pub resident: bool,
}

impl Entry {
    /// Whether the program runs under the Linux ABI personality.
    pub fn is_linux(&self) -> bool {
        self.abi.as_deref() == Some("linux")
    }

    /// Whether the entry is a jar for LazyVM's `lazyvm-ui` (`abi = "lazyvm"`).
    pub fn is_lazyvm(&self) -> bool {
        self.abi.as_deref() == Some("lazyvm")
    }

    /// The ABI name an installed row records: `native`, `linux` or `lazyvm`.
    pub fn abi_name(&self) -> &'static str {
        if self.is_linux() {
            "linux"
        } else if self.is_lazyvm() {
            "lazyvm"
        } else {
            "native"
        }
    }
}

/// `[[mime]]`: one handled file type.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MimeHandler {
    #[serde(rename = "type")]
    pub mime_type: String,
    pub verbs: Vec<String>,
    #[serde(default)]
    pub icon: Option<String>,
}

/// `[permissions]`: the capabilities the app asks for.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Permissions {
    #[serde(default)]
    pub interfaces: Vec<String>,
    #[serde(default)]
    pub topics: Vec<String>,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub network: Vec<String>,
    /// `develop = true`: the app may run apps the user is developing under
    /// their own approved permissions (an IDE's Play, issue #529). It compiles
    /// to the kernel rule that lets the app spawn a child into a `dev:` label
    /// (`os.lazy.process.label.spawn.v1`); `pkgd` still asks the user before
    /// each development label gets its rules.
    #[serde(default)]
    pub develop: bool,
}

/// `[processes.<name>]`: a helper program of the app and the narrower label
/// it runs under (`app:<system_name>/<name>`, issue #832).
///
/// The app starts `program` (an absolute path, run with `execve`) and the
/// kernel gives that image the child label instead of the app's own. The label
/// can only hold a subset of the app's permissions ([`crate::validate`] refuses
/// a table that asks for more), and a process in it may not start programs
/// itself. The fields have the syntax and meaning of the same-named fields of
/// `[permissions]`; there is no `topics` (a child owns no `app/<id>/`
/// namespace) and no `develop`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Process {
    /// The executable, as the image names it: an absolute path
    /// (`/system/bin/webprocess`).
    pub program: String,
    #[serde(default)]
    pub interfaces: Vec<String>,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub network: Vec<String>,
}

/// Parse the manifest text, tolerating a leading UTF-8 BOM. A TOML syntax
/// error, an unknown field, or a missing field becomes a single [`Problem`].
pub(crate) fn parse(text: &str) -> Result<Manifest, ManifestError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    toml::from_str(text).map_err(|error| ManifestError::new(vec![problem(format!("{error}"))]))
}

/// Collapse a multi-line parser error into one installer-friendly line.
fn problem(message: String) -> Problem {
    let mut one_line = String::with_capacity(message.len());
    for word in message.split_whitespace() {
        if !one_line.is_empty() {
            one_line.push(' ');
        }
        one_line.push_str(word);
    }
    Problem::new(one_line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;

    const MINIMAL: &str = "\
[app]
name = \"Demo\"
system_name = \"org.lazy.demo\"
author = \"Tester\"
version = \"1.0.0\"

[entry]
binary = \"bin/app.elf\"
";

    #[test]
    fn parses_a_minimal_manifest() {
        let manifest = parse(MINIMAL).expect("valid");
        assert_eq!(manifest.app.name, "Demo");
        assert_eq!(manifest.entry.binary, "bin/app.elf");
        assert!(manifest.mime.is_empty());
        assert!(manifest.permissions.network.is_empty());
        assert_eq!(manifest.app.category(), Category::Accessories);
        assert!(!manifest.entry.autostart);
        assert_eq!(manifest.app.parsed_version(), Version::parse("1.0").ok());
    }

    #[test]
    fn category_and_autostart_parse() {
        let text = MINIMAL.replace(
            "version = \"1.0.0\"",
            "version = \"1.0.0\"\ncategory = \"graphics\"",
        ) + "autostart = true\n";
        let manifest = parse(&text).expect("valid");
        assert_eq!(manifest.app.category(), Category::Graphics);
        assert!(manifest.entry.autostart);
        assert!(parse(&format!("{MINIMAL}autostart = \"yes\"\n")).is_err());
        assert!(!manifest.entry.resident);
        let resident = parse(&format!("{MINIMAL}resident = true\n")).expect("valid");
        assert!(resident.entry.resident);
        assert!(parse(&format!("{MINIMAL}resident = 1\n")).is_err());
        for category in Category::ALL {
            assert_eq!(Category::parse(category.as_str()), Some(category));
        }
        assert_eq!(Category::parse("Graphics"), None);
    }

    #[test]
    fn tolerates_crlf_and_a_bom() {
        let crlf = MINIMAL.replace('\n', "\r\n");
        assert!(parse(&crlf).is_ok());
        let bom = format!("\u{feff}{MINIMAL}");
        assert!(parse(&bom).is_ok());
    }

    #[test]
    fn empty_and_invalid_documents_are_errors_not_panics() {
        assert!(parse("").is_err());
        assert!(parse("this is not toml = = =").is_err());
        assert!(parse("[app]\nname = 3\n").is_err());
    }

    #[test]
    fn unknown_and_missing_fields_are_rejected() {
        let unknown = MINIMAL.replace(
            "author = \"Tester\"",
            "author = \"Tester\"\ncolour = \"red\"",
        );
        assert!(parse(&unknown).is_err());
        let missing = MINIMAL.replace("version = \"1.0.0\"\n", "");
        assert!(parse(&missing).is_err());
    }
}
