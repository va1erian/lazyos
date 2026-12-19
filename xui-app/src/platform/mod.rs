//! The LazyOS platform layer shared by the migrated apps: argument validation,
//! the pickers' default folder, the Paint storage and atomic writes, the Files
//! launcher, the clipboard client, the drag-and-drop `text/uri-list` codec,
//! the audio transport, the print spooler's interface, the central topics
//! broker's publisher, the Settings app's config store and system
//! services, and the transport of webd's light views.
//!
//! Everything here is behind a small, testable seam so the apps stay portable
//! and the OS specifics live in one place.

pub mod accounts;
pub mod appsecret;
pub mod argv;
pub mod audio;
pub mod clipboard;
pub mod confd_store;
pub mod dirs;
pub mod elevd;
pub mod launcher;
pub mod messenger;
pub mod notify;
pub mod pkg;
pub mod print;
pub mod storage;
pub mod system;
pub mod topics;
pub mod urilist;
// Raw fds (`std::os::fd`): LazyOS-only, so the host build of `lazyrad-os`'s
// `lzpack` packager (tools/lazyrad/package.py) still compiles on Windows.
#[cfg(any(unix, target_os = "wasi"))]
pub mod webd;
