//! Turning an archive into what the installer shows: the `PackageInfo` of
//! `Inspect`, with every reason the package cannot be installed in `problems`.
//!
//! A package that fails validation is not an error reply: it is a `PackageInfo`
//! whose `problems` list says why, so a GUI can show all of them at once. The
//! same function feeds `Install`, which refuses on a non-empty list, so what was
//! shown and what is enforced cannot differ.
//!
//! It lives here, not in `pkgd`, so a client that must not call `pkgd` (the
//! LazyRAD IDE, whose label `pkgd` refuses) pre-checks a package with the very
//! same function, in its own process.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use lazyos_crypto::hex;
use lazypkg::{OpenError, Package};
use messenger_generated::os_lazy_pkgd_v1::{MimeHandler, PackageInfo};

use crate::{explain, layout, rules};

/// Most permission entries one package may request. The consent screen lists
/// every one (a truncated list would hide what was approved), and the reply
/// must fit one Messenger buffer.
pub const MAX_PERMISSIONS: usize = 24;
/// Most problems reported; the rest are summarised in one line.
const MAX_PROBLEMS: usize = 12;
/// Longest problem line kept, in characters.
const MAX_PROBLEM_CHARS: usize = 200;

/// A package that opened, with the info built from it.
pub struct Assessed<'a> {
    pub package: Package<'a>,
    pub info: PackageInfo,
}

/// Open and assess `bytes` for this system's CPU ([`lazypkg::arch::RUNNING`]).
/// `Err` is the info of an archive that did not even open (only `problems` is
/// filled); `Ok` may still carry problems.
pub fn assess(bytes: &[u8]) -> Result<Assessed<'_>, Box<PackageInfo>> {
    assess_on(bytes, lazypkg::arch::RUNNING)
}

/// [`assess`] for a system running the CPU named `running`: a package built
/// for another CPU gets a problem that says which one it needs.
pub fn assess_on<'a>(bytes: &'a [u8], running: &str) -> Result<Assessed<'a>, Box<PackageInfo>> {
    let package = match Package::open(bytes) {
        Ok(package) => package,
        Err(error) => {
            return Err(Box::new(PackageInfo {
                problems: open_problems(&error),
                ..PackageInfo::default()
            }))
        }
    };
    let manifest = package.manifest();
    let mut problems = Vec::new();
    if let Err(why) = lazypkg::arch::check(manifest, running) {
        problems.push(why);
    }
    let permissions = explain::permissions(manifest);
    // The rows that describe a developer tool's class are fixed text, not
    // requests, so they do not count against the cap.
    let requested = permissions
        .iter()
        .filter(|row| !explain::tool::is_class_row(row))
        .count();
    if requested > MAX_PERMISSIONS {
        problems.push(format!(
            "the package requests {requested} permissions; at most {MAX_PERMISSIONS} are allowed"
        ));
    }
    // What `pkgd` will load: the app's rules, then each process table's, so a
    // `files` entry the file gate cannot compile is refused here and not at
    // boot (where the app would be left without a policy).
    let compiled = rules::compile(manifest)
        .and_then(|_| rules::installed(manifest))
        .and_then(|_| rules::children(manifest));
    if let Err(error) = compiled {
        problems.push(format!("{error}"));
    }
    let install_dir = package.install_dir();
    if !layout::valid_install_dir(&install_dir) {
        problems.push(String::from(
            "the package's install directory name is malformed",
        ));
    }
    let info = PackageInfo {
        name: manifest.app.name.clone(),
        system_name: manifest.app.system_name.clone(),
        author: manifest.app.author.clone(),
        version: manifest.app.version.clone(),
        description: manifest.app.description.clone().unwrap_or_default(),
        digest: hex::encode(&package.digest()),
        install_dir,
        mime: manifest
            .mime
            .iter()
            .map(|handler| MimeHandler {
                mime_type: handler.mime_type.clone(),
                verbs: handler.verbs.clone(),
                has_icon: handler.icon.is_some(),
            })
            .collect(),
        permissions,
        problems: cap(problems),
        category: String::from(manifest.app.category().as_str()),
        autostart: manifest.entry.autostart,
    };
    Ok(Assessed { package, info })
}

/// Every reason `Package::open` refused an archive, one string each.
fn open_problems(error: &OpenError) -> Vec<String> {
    match error {
        OpenError::Manifest(manifest) => cap(manifest
            .problems()
            .iter()
            .map(|problem| format!("manifest: {}", problem.message()))
            .collect()),
        other => alloc::vec![format!("{other}")],
    }
}

/// At most [`MAX_PROBLEMS`] lines, the overflow folded into one.
fn cap(problems: Vec<String>) -> Vec<String> {
    let mut problems: Vec<String> = problems
        .into_iter()
        .map(|problem| problem.chars().take(MAX_PROBLEM_CHARS).collect())
        .collect();
    if problems.len() > MAX_PROBLEMS {
        let more = problems.len() - MAX_PROBLEMS;
        problems.truncate(MAX_PROBLEMS);
        problems.push(format!("and {more} more problems"));
    }
    problems
}
