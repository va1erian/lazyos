//! `os.lazy.sysvipc.v1` (`idl/sysvipc.midl`, docs/architecture/sysv-ipc.md):
//! System V shared memory, message queues and semaphores by number, for native
//! programs that talk to Linux ones. The kernel answers, as the calling task.

use super::client::Native;

/// The generated stubs.
pub use messenger_generated::os_lazy_sysvipc_v1 as wire;

pub use wire::{ObjectInfo, Operation, QueueInfo, SegmentInfo, Semaphore};

/// The registry name, there from boot on.
pub const NAME: &str = wire::SERVICE_NAME;

/// A blocking client.
pub type Client = wire::Client<Native>;

/// Why a call failed: a Linux errno and a sentence.
pub type ClientError = wire::ClientError;
