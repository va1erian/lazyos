//! `os.lazy.mqueue.v1` (`idl/mqueue.midl`, docs/architecture/message-queues.md):
//! POSIX message queues by name, for native programs that talk to Linux ones.
//! The kernel answers, as the calling task.

use super::client::Native;

/// The generated stubs.
pub use messenger_generated::os_lazy_mqueue_v1 as wire;

pub use wire::{QueueInfo, ReceiveReply};

/// The registry name, there from boot on.
pub const NAME: &str = wire::SERVICE_NAME;

/// A blocking client.
pub type Client = wire::Client<Native>;

/// Why a call failed: a Linux errno and a sentence.
pub type ClientError = wire::ClientError;
