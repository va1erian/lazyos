//! The broker's side of `idl/topics.midl` that the generated `dispatch` does
//! not cover: the request of its own soak self-call.

use alloc::vec::Vec;
use libmessenger::client::Connection;
use libmessenger::{flags, Parcel};
use messenger_generated::os_lazy_messenger_topics_v1 as wire;
use user::messenger::client::Native;
use user::messenger::topics_client::INTERFACE;

/// A `Ping` request, for the broker's soak self-call.
pub(super) fn ping_request() -> Parcel {
    Connection::<Native>::request(
        INTERFACE,
        wire::METHOD_PING,
        flags::ALLOW_NESTED,
        Vec::new(),
        Vec::new(),
    )
}
