//! The preopens an installed WASI app is started with (stage WA4c of
//! docs/arch-abstraction-plan.md 5.3), on the WebAssembly kernel only.
//!
//! A WASI program reaches files through the directories it starts with,
//! and the kernel stamps none of its own. `init` derives them at each
//! launch from the package (`pkgstore::preopens`): the app's install
//! directory and one directory per `files` rule of the manifest `pkgd`
//! stored, `$HOME` being the session's (the row's `HOME=`), so a package
//! that declares no files reads its own files and nothing else. The child
//! opens each as itself, stamped with its credential and label, so a
//! preopen grants nothing its identity does not hold. The list is kept on
//! the row: a restart gets the same directories, and a directory created
//! after the launch is reached only from the next `Launch`.
//!
//! A built-in program has no package (LazyShell, stage WA3b): its registry
//! row names its directories (`AppSpec::dirs`, `pkgstore::preopens::fixed`),
//! with the same rules: what is not there is left out and counted, and the
//! root is never one. The login screen names none.
//!
//! Serial: `INIT:LAUNCH:PREOPENS app=<id> n=<count>` per launch, a
//! `INIT:LAUNCH:PREOPEN:MISSING app=<id> n=<count>` when rules name a path
//! that is not on the volume (or a `$HOME` rule meets no home: the app
//! starts with less than it declared, and said so), and
//! `INIT:LAUNCH:PREOPENS:FAIL app=<id> <why>` when the package's rules
//! cannot be turned into preopens (the launch is refused rather than
//! started with more, or with a root).

use alloc::string::String;
use alloc::vec::Vec;

use pkgstore::preopens::{self, Node};
use user::files::{self, Kind};
use user::trace;

use super::apps::{AppSpec, Dir};
use super::installed::{stored_manifest, InstalledApp};

/// The preopens of `app` for a launch whose environment is `env`; `None`
/// when they cannot be derived (said on serial).
pub(super) fn of(app: &InstalledApp, env: &[String]) -> Option<Vec<String>> {
    let Some(manifest) = stored_manifest(app.install_dir) else {
        trace::line!(
            trace::Channel::Init,
            "LAUNCH:PREOPENS:FAIL app={} its stored manifest cannot be read",
            app.id
        );
        return None;
    };
    let home = env.iter().find_map(|entry| entry.strip_prefix("HOME="));
    let derived = pkgstore::layout::install_path(app.install_dir)
        .map_err(|_| preopens::PreopenError::NotNormal(String::from(app.install_dir)))
        .and_then(|root| preopens::derive(&root, home, &manifest.permissions.files, node));
    let found = match derived {
        Ok(found) => found,
        Err(why) => {
            trace::line!(
                trace::Channel::Init,
                "LAUNCH:PREOPENS:FAIL app={} {why}",
                app.id
            );
            return None;
        }
    };
    report(app.id, &found);
    Some(found.paths)
}

/// The preopens of a built-in program: the directories its row names, the
/// session's home for [`Dir::Home`]; `None` when they cannot be (said on
/// serial).
pub(super) fn of_builtin(app: &AppSpec, env: &[String]) -> Option<Vec<String>> {
    let home = env.iter().find_map(|entry| entry.strip_prefix("HOME="));
    let dirs = app.dirs.iter().map(|dir| match dir {
        // A home not in normal form (or the root) is no home.
        Dir::Home => home.filter(|home| preopens::normal(home) && *home != "/"),
        Dir::At(path) => Some(*path),
    });
    let found = match preopens::fixed(dirs, node) {
        Ok(found) => found,
        Err(why) => {
            trace::line!(
                trace::Channel::Init,
                "LAUNCH:PREOPENS:FAIL app={} {why}",
                app.id
            );
            return None;
        }
    };
    report(app.id, &found);
    Some(found.paths)
}

/// Say what a launch's preopens came to: how many, and how many of the
/// directories named are not there. A count, not the paths: `init` looks
/// with its own privileges, so a path would tell a third-party package
/// whether something exists where its own identity cannot see.
fn report(app: &str, found: &preopens::Preopens) {
    if !found.missing.is_empty() {
        trace::line!(
            trace::Channel::Init,
            "LAUNCH:PREOPEN:MISSING app={app} n={}",
            found.missing.len()
        );
    }
    trace::line!(
        trace::Channel::Init,
        "LAUNCH:PREOPENS app={app} n={}",
        found.paths.len()
    );
}

/// The Linux personality's synthetic `/proc` (`kernel/src/process/linux/procfs.rs`):
/// no volume holds it, but a WASI child opens its preopens through that
/// personality, which serves it.
const SYNTHETIC_PROC: &str = "/proc";

/// What `path` names for the child: the synthetic `/proc` and its files, or
/// what is on the volume, as `init` sees it.
fn node(path: &str) -> Node {
    if path == SYNTHETIC_PROC || path.strip_prefix(SYNTHETIC_PROC) == Some("/self") {
        return Node::Dir;
    }
    if path
        .strip_prefix(SYNTHETIC_PROC)
        .is_some_and(|rest| rest.starts_with('/'))
    {
        return Node::File;
    }
    match files::stat(path) {
        Ok((_, Kind::Dir)) => Node::Dir,
        Ok((_, Kind::File)) => Node::File,
        // A WASI program goes through no link, so one opens nothing for it.
        Ok((_, Kind::Link)) | Err(_) => Node::Missing,
    }
}
