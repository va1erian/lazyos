//! `os.lazy.shm.v1` (`idl/shm.midl`, docs/architecture/shared-memory.md): POSIX
//! shared memory objects by name, for native programs that share bytes with
//! Linux ones. The kernel answers, as the calling task.

use super::client::Native;

/// The generated stubs.
pub use messenger_generated::os_lazy_shm_v1 as wire;

pub use wire::ObjectInfo;

/// The registry name, there from boot on.
pub const NAME: &str = wire::SERVICE_NAME;

/// A blocking client.
pub type Client = wire::Client<Native>;

/// Why a call failed: a Linux errno and a sentence.
pub type ClientError = wire::ClientError;
