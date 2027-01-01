//! `os.lazy.vfs.v1` (`idl/vfs.midl`, docs/architecture/kernel-services.md):
//! symbolic links and the paths through them, for native programs. The native
//! file calls follow no link (`ELOOP`); [`Client::real_path`] gives the path
//! to hand them. The kernel answers, as the calling task.

use super::client::Native;

/// The generated stubs.
pub use messenger_generated::os_lazy_vfs_v1 as wire;

pub use wire::NodeInfo;

/// The registry name, there from boot on.
pub const NAME: &str = wire::SERVICE_NAME;

/// A blocking client.
pub type Client = wire::Client<Native>;

/// Why a call failed: a Linux errno and a sentence.
pub type ClientError = wire::ClientError;
