//! `os.lazy.memory.v1` (`idl/memory.midl`, docs/architecture/virtual-memory.md):
//! keeping the program's own memory in, for one that must not wait when it
//! touches it. The kernel answers, for the calling task.

use super::client::Native;

/// The generated stubs.
pub use messenger_generated::os_lazy_memory_v1 as wire;

/// The registry name, there from boot on.
pub const NAME: &str = wire::SERVICE_NAME;

/// A blocking client.
pub type Client = wire::Client<Native>;

/// Why a call failed: a Linux errno and a sentence.
pub type ClientError = wire::ClientError;
