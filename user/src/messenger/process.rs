//! `os.lazy.process.v1` (`idl/process.midl`, docs/architecture/procfs.md): the
//! processes of the system, for native programs. The kernel answers, as the
//! calling task; the files under `/proc` say the same.

use super::client::Native;

/// The generated stubs.
pub use messenger_generated::os_lazy_process_v1 as wire;

pub use wire::{ProcessInfo, SystemInfo};

/// The registry name, there from boot on.
pub const NAME: &str = wire::SERVICE_NAME;

/// A blocking client.
pub type Client = wire::Client<Native>;

/// Why a call failed: a Linux errno and a sentence.
pub type ClientError = wire::ClientError;
