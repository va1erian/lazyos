//! The directories a WASI app starts with (stage WA4c of
//! docs/arch-abstraction-plan.md 5.3): its preopens, derived from its
//! package.
//!
//! A WASI program reaches files only through the directory descriptors it
//! was given at its start; the kernel stamps none of its own (no root, no
//! home). For an installed app `init` names them in the `spawnv` request,
//! and they come from the package alone:
//!
//! 1. its own install directory, always: a package reads its own files (the
//!    LazyRAD player finds its project there, an app its icons), and
//!    `/apps` is root's, so the directory grants no write;
//! 2. one directory for each `files` rule of the manifest, `$HOME` expanded
//!    to the session's home: the rule's path when it is a directory, its
//!    parent when it names a file (WASI preopens are directories; a file
//!    directly under `/` is refused, `/` is never preopened), left out when
//!    it does not exist (the kernel would refuse to open it anyway).
//!
//! A preopen grants nothing the app's identity does not hold: the child
//! opens each as itself, with its credential and label
//! (`kernel/src/process/preopens.rs`). It scopes what WASI's path calls
//! reach; the identity stays the boundary. A rule's `read:` or `write:` is
//! not carried: what the child may do under a preopen is what its identity
//! and label allow, as for any program on LazyOS (and an app that imports
//! `lazyos.syscall` can name absolute paths natively anyway). On x86-64 the same rules are
//! consent only (`crate::rules`), so the list is derived only where it is
//! used.

use alloc::string::String;
use alloc::vec::Vec;

/// Most preopens one child gets (`lazyos_sys::spawn::SPAWN_PREOPENS_MAX`).
pub const COUNT_MAX: usize = 8;
/// Largest block of their paths, NULs included
/// (`lazyos_sys::spawn::SPAWN_PREOPENS_BLOCK_MAX`).
pub const BLOCK_MAX: usize = 1024;

/// What a path names on the volume, as the caller found it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Node {
    Dir,
    File,
    Missing,
}

/// The preopens of one launch, and the rules whose path does not exist.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Preopens {
    /// Absolute directories in normal form, the install directory first.
    pub paths: Vec<String>,
    /// The expanded paths left out because nothing is there.
    pub missing: Vec<String>,
}

/// Why no preopens could be derived: the launch is refused rather than
/// started with fewer directories than its package names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreopenError {
    /// The install directory or the home is not an absolute path in normal
    /// form.
    NotNormal(String),
    /// A `files` rule the manifest grammar refuses (`filepolicy::parse`).
    Rule(String),
    /// More directories than [`COUNT_MAX`], or a block past [`BLOCK_MAX`].
    TooMany,
    /// A file rule whose directory is `/`: its preopen would be the root.
    Root(String),
}

impl core::fmt::Display for PreopenError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            PreopenError::NotNormal(path) => write!(f, "{path:?} is not an absolute normal path"),
            PreopenError::Rule(rule) => write!(f, "files entry {rule:?} is malformed"),
            PreopenError::Root(path) => {
                write!(f, "{path:?} is a file under / (no root preopen)")
            }
            PreopenError::TooMany => write!(
                f,
                "more than {COUNT_MAX} directories or {BLOCK_MAX} bytes of paths"
            ),
        }
    }
}

/// Whether `path` is absolute and in normal form: no empty, `.` or `..`
/// segment and no trailing `/` (only `/` itself ends in one). The rule the
/// kernel checks a preopen block against.
pub fn normal(path: &str) -> bool {
    if path == "/" {
        return true;
    }
    path.strip_prefix('/').is_some_and(|rest| {
        rest.split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
    })
}

/// The preopens of an app installed at `install_dir` (absolute), started
/// with `home` as its `$HOME` (absolute; `None` when the session has none
/// or it is not in normal form, and a `$HOME` rule then names nothing), from its manifest's `files`
/// rules. `node` says what a path names on the volume.
pub fn derive<S: AsRef<str>>(
    install_dir: &str,
    home: Option<&str>,
    files: &[S],
    node: impl Fn(&str) -> Node,
) -> Result<Preopens, PreopenError> {
    if !normal(install_dir) {
        return Err(PreopenError::NotNormal(String::from(install_dir)));
    }
    // A home not in normal form is no home: a `$HOME` rule then names
    // nothing (reported missing), and a package without one is unaffected.
    let home = home.filter(|home| normal(home));
    let mut out = Preopens::default();
    add(&mut out.paths, String::from(install_dir));
    for rule in files {
        let rule = rule.as_ref();
        let parsed = filepolicy::parse(rule).map_err(|_| PreopenError::Rule(String::from(rule)))?;
        let base = match (parsed.home, home) {
            (false, _) => "",
            (true, Some(home)) if home != "/" => home,
            (true, Some(_)) => "",
            (true, None) => {
                out.missing.push(String::from(rule));
                continue;
            }
        };
        let mut path = String::from(base);
        for segment in &parsed.segments {
            path.push('/');
            path.push_str(segment);
        }
        match node(&path) {
            Node::Dir => add(&mut out.paths, path),
            Node::File => match parent(&path) {
                Some(dir) => add(&mut out.paths, dir),
                None => return Err(PreopenError::Root(path)),
            },
            Node::Missing => out.missing.push(path),
        }
    }
    let block: usize = out.paths.iter().map(|path| path.len() + 1).sum();
    if out.paths.len() > COUNT_MAX || block > BLOCK_MAX {
        return Err(PreopenError::TooMany);
    }
    Ok(out)
}

/// The preopens of a built-in program, which has no package (stage WA3b:
/// LazyShell): the directories its registry row names, in order, a `None`
/// standing for the session's home when the session has none. A directory
/// not on the volume (or not a directory) is left out and listed as
/// missing; `/` and a path not in normal form refuse the launch, as does a
/// list past the spawn limits.
pub fn fixed<'a>(
    dirs: impl IntoIterator<Item = Option<&'a str>>,
    node: impl Fn(&str) -> Node,
) -> Result<Preopens, PreopenError> {
    let mut out = Preopens::default();
    for dir in dirs {
        let Some(dir) = dir else {
            out.missing.push(String::from("$HOME"));
            continue;
        };
        if dir == "/" {
            return Err(PreopenError::Root(String::from(dir)));
        }
        if !normal(dir) {
            return Err(PreopenError::NotNormal(String::from(dir)));
        }
        match node(dir) {
            Node::Dir => add(&mut out.paths, String::from(dir)),
            Node::File | Node::Missing => out.missing.push(String::from(dir)),
        }
    }
    let block: usize = out.paths.iter().map(|path| path.len() + 1).sum();
    if out.paths.len() > COUNT_MAX || block > BLOCK_MAX {
        return Err(PreopenError::TooMany);
    }
    Ok(out)
}

/// The directory holding `path` (absolute, normal); `None` when that is
/// `/`, which is never preopened.
fn parent(path: &str) -> Option<String> {
    match path.rfind('/') {
        Some(0) | None => None,
        Some(at) => Some(String::from(&path[..at])),
    }
}

/// Add `path` unless it is listed. A directory nested in a listed one is
/// kept: the child opens each as itself, and an outer one it may not open
/// must not take an inner one it may with it.
fn add(paths: &mut Vec<String>, path: String) {
    if !paths.contains(&path) {
        paths.push(path);
    }
}

#[cfg(test)]
#[path = "preopens_tests.rs"]
mod tests;
