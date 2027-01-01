//! `os.lazy.identity.v1` (`idl/identity.midl`, docs/architecture/identity.md):
//! the calling task's own user and group ids, for native programs. The kernel
//! answers, and only about the caller.

use super::client::Native;

/// The generated stubs.
pub use messenger_generated::os_lazy_identity_v1 as wire;

pub use wire::Ids;

/// The registry name, there from boot on.
pub const NAME: &str = wire::SERVICE_NAME;

/// A blocking client.
pub type Client = wire::Client<Native>;

/// Why a call failed: a Linux errno and a sentence.
pub type ClientError = wire::ClientError;
