//! The directories a WASI child starts with (stage WA4a,
//! docs/arch-abstraction-plan.md 5.3): its preopens.
//!
//! A WASI program reaches files only through directory descriptors it was
//! given (`path_open` is relative to one); the ones it starts with are its
//! preopens. None by default: no root, no home. The spawner names them in
//! the `spawnv` request ([`super::spawnv::personality::PREOPENS`], words
//! 20-22: a block of [`COUNT_MAX`] at most NUL-terminated absolute paths),
//! the kernel checks each is a plain absolute path and keeps the block here
//! by the child's slot. The child opens them itself at its first WASI call
//! (`linux::wasi::preopen`), as itself: its stamped credential and label
//! decide whether each directory may be opened, as for any other open, so a
//! preopen grants nothing the child's identity does not already hold. It
//! scopes what WASI's path calls reach; the identity is the boundary.

use alloc::vec::Vec;

use crate::sync::lock::Lock;
use crate::task::MAX_TASKS;

/// Most preopens one child gets.
pub const COUNT_MAX: u64 = 8;
/// Largest preopen block, its NULs included.
pub const BLOCK_MAX: u64 = 1024;

/// The preopen blocks of children that have not opened theirs yet.
static PENDING: Lock<[Option<Vec<u8>>; MAX_TASKS]> =
    Lock::new("wasi preopens", [const { None }; MAX_TASKS]);

/// Whether `block` is exactly `count` NUL-terminated paths, each absolute,
/// UTF-8 and already in normal form: no empty, `.` or `..` component and
/// no trailing `/` (only `/` itself ends in one). A path that needs folding
/// is refused rather than folded: the spawner names what it means.
pub fn valid(block: &[u8], count: u64) -> bool {
    if count == 0 || count > COUNT_MAX || block.len() as u64 > BLOCK_MAX {
        return false;
    }
    if block.last() != Some(&0) {
        return false;
    }
    let paths: Vec<&[u8]> = block[..block.len() - 1].split(|byte| *byte == 0).collect();
    paths.len() as u64 == count && paths.iter().all(|path| normal(path))
}

/// Whether `path` is an absolute path in normal form.
fn normal(path: &[u8]) -> bool {
    let Ok(path) = core::str::from_utf8(path) else {
        return false;
    };
    if path == "/" {
        return true;
    }
    let Some(rest) = path.strip_prefix('/') else {
        return false;
    };
    rest.split('/')
        .all(|part| !part.is_empty() && part != "." && part != "..")
}

/// Keep `block` for the child in `slot` (replacing any earlier one).
pub fn set(slot: usize, block: Vec<u8>) {
    let previous = PENDING
        .lock()
        .get_mut(slot)
        .and_then(|entry| entry.replace(block));
    drop(previous);
}

/// The paths the task in `slot` was given and has not opened, once: the
/// block is gone after this. Only WASI tasks open preopens.
#[cfg(target_arch = "wasm32")]
pub fn take(slot: usize) -> Vec<alloc::string::String> {
    let block = PENDING.lock().get_mut(slot).and_then(Option::take);
    let Some(block) = block else {
        return Vec::new();
    };
    block
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .filter_map(|path| core::str::from_utf8(path).ok())
        .map(alloc::string::String::from)
        .collect()
}

/// Forget `slot`'s block: the task was reaped before it opened them.
pub fn forget(slot: usize) {
    let previous = PENDING.lock().get_mut(slot).and_then(Option::take);
    drop(previous);
}

/// How many slots hold a block (the suite's leak checks).
#[cfg(lazyos_tests)]
pub fn live_count() -> usize {
    PENDING
        .lock()
        .iter()
        .filter(|entry| entry.is_some())
        .count()
}
