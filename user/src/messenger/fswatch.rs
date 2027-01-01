//! `os.lazy.fswatch.v1` (`idl/fswatch.midl`, docs/architecture/file-watches.md):
//! being told of changes to files.
//! The kernel answers, as the calling task.

use super::client::Native;

/// The generated stubs.
pub use messenger_generated::os_lazy_fswatch_v1 as wire;

pub use wire::Change;

/// The registry name, there from boot on.
pub const NAME: &str = wire::SERVICE_NAME;

/// A blocking client.
pub type Client = wire::Client<Native>;

/// Why a call failed: a Linux errno and a sentence.
pub type ClientError = wire::ClientError;
