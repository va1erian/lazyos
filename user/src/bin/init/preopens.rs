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
//! the row: a restart gets the same directories.
//!
//! Serial: `INIT:LAUNCH:PREOPENS app=<id> n=<count>` per launch, a
//! `INIT:LAUNCH:PREOPEN:MISSING app=<id> path=<path>` per rule whose path is
//! not on the volume (or a `$HOME` rule with no home: the app starts with
//! less than it declared, and said so), and
//! `INIT:LAUNCH:PREOPENS:FAIL app=<id> <why>` when the package's rules
//! cannot be turned into preopens (the launch is refused rather than
//! started with more, or with a root).

use alloc::string::String;
use alloc::vec::Vec;

use pkgstore::preopens::{self, Node};
use user::files::{self, Kind};
use user::trace;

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
    for path in &found.missing {
        trace::line!(
            trace::Channel::Init,
            "LAUNCH:PREOPEN:MISSING app={} path={path}",
            app.id
        );
    }
    trace::line!(
        trace::Channel::Init,
        "LAUNCH:PREOPENS app={} n={}",
        app.id,
        found.paths.len()
    );
    Some(found.paths)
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
        Err(_) => Node::Missing,
    }
}
