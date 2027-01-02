//! `os.lazy.signal.v1` (`idl/signal.midl`, docs/architecture/wait-signals.md):
//! sending, holding back and taking signals, for native programs.
//! The kernel answers, as the calling task.

use super::client::Native;

/// The generated stubs.
pub use messenger_generated::os_lazy_signal_v1 as wire;

pub use wire::Taken;

/// The registry name, there from boot on.
pub const NAME: &str = wire::SERVICE_NAME;

/// A blocking client.
pub type Client = wire::Client<Native>;

/// Why a call failed: a Linux errno and a sentence.
pub type ClientError = wire::ClientError;
