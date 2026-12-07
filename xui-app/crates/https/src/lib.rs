//! HTTPS for LazySky and LazyAgent: one rustls configuration, a ureq
//! connector, a resolver that stays on the calling thread, a capped blocking
//! request path and a streaming one (docs/ai-agent-plan.md §2 and §5.2).
//!
//! `tls.rs`, `roots.rs` and `resolve.rs` were adapted from the fetcher of
//! LazyWeb, the Blitz browser (removed), which was declared GPL-2.0-only.
//! This crate is GPL-3.0-or-later and shared by the two apps that may link
//! it; it names no xui type and no LazyOS crate but `fhs` (paths only).

mod http;
mod policy;
mod resolve;
pub mod roots;
mod tls;

use std::path::PathBuf;
use std::sync::Arc;

pub use http::{Http, HttpOptions, Policy, Response, StreamResponse, Watch, REFUSED};
pub use tls::is_stopped;

/// The error a stopped read fails with, for tests that pin its kind.
#[doc(hidden)]
pub fn stopped_for_test() -> std::io::Error {
    tls::stopped_error()
}

/// Where the TLS trust anchors come from.
#[derive(Clone, Debug)]
pub enum Roots {
    /// A PEM bundle on disk (LazyOS: `fhs::etc::CA_BUNDLE`).
    Bundle(PathBuf),
    /// A PEM bundle in memory (tests; a throwaway CA).
    Pem(Arc<Vec<u8>>),
    /// The host's trust store (feature `native-roots`, desktop only).
    Native,
}

impl Roots {
    /// LazyOS's trust anchors: the bundle `SSL_CERT_FILE` names, else the first
    /// of the system bundle and the Linux-conventional one that exists, else
    /// the system bundle's path (so a failure names it).
    pub fn lazyos() -> Roots {
        let from_env = std::env::var_os("SSL_CERT_FILE").filter(|v| !v.is_empty());
        let path = from_env.map(PathBuf::from).unwrap_or_else(|| {
            [fhs::etc::CA_BUNDLE, fhs::etc::LINUX_CA_BUNDLE]
                .iter()
                .map(PathBuf::from)
                .find(|path| path.is_file())
                .unwrap_or_else(|| PathBuf::from(fhs::etc::CA_BUNDLE))
        });
        Roots::Bundle(path)
    }
}

/// Installs `nettls-crypto` as the process's default rustls provider (the
/// GPLv2-compatible one, docs/tls-plan.md §3.2). Call it once, before any
/// thread starts; `false` means another provider was already installed. The
/// crate's own TLS configuration names its provider explicitly, so this only
/// matters to other rustls users in the same process.
pub fn install_tls_provider() -> bool {
    rustls::crypto::CryptoProvider::install_default(nettls_crypto::provider()).is_ok()
}
