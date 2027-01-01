//! `os.lazy.identity.v1` (`idl/identity.midl`): the calling task's own ids, for
//! programs that speak Messenger instead of Linux calls. Each change is the one
//! [`credentials::change_ids`] call its Linux twin makes, for the current task
//! and no other; that function judges and audits it.

use alloc::vec::Vec;

use libmessenger::client::Errno;
use libmessenger::server::{bad_reply, Caller, Fault};
use libmessenger::ParcelView;
use messenger_generated::os_lazy_identity_v1 as wire;

use super::{encode, Request};
use crate::ipc::credentials::{self, Change, Ids, Whose};
use crate::task;

/// The registry name.
pub const NAME: &str = wire::SERVICE_NAME;
/// The interface id.
pub const INTERFACE: u64 = wire::INTERFACE_ID;

/// The id Linux reads as "leave it alone"; no user or group has it.
const NO_ID: u32 = u32::MAX;

/// Answer one request as the current task.
pub fn serve(parcel: &ParcelView<'_>) -> Vec<u8> {
    let reply = wire::dispatch(&mut Identity, &Request(parcel));
    encode(&reply, || {
        bad_reply(parcel.header.interface_id, parcel.header.method)
    })
}

/// The interface's handler. It keeps nothing between calls.
struct Identity;

impl wire::Server for Identity {
    fn get(&mut self, _cx: &Caller) -> Result<wire::GetReply, Fault> {
        Ok(wire::GetReply {
            user: ids(Whose::User),
            group: ids(Whose::Group),
        })
    }

    fn set_user(
        &mut self,
        _cx: &Caller,
        real: Option<u32>,
        effective: Option<u32>,
        saved: Option<u32>,
    ) -> Result<(), Fault> {
        change(Whose::User, [real, effective, saved])
    }

    fn set_group(
        &mut self,
        _cx: &Caller,
        real: Option<u32>,
        effective: Option<u32>,
        saved: Option<u32>,
    ) -> Result<(), Fault> {
        change(Whose::Group, [real, effective, saved])
    }
}

fn ids(whose: Whose) -> wire::Ids {
    let Ids {
        real,
        effective,
        saved,
    } = credentials::ids_of(task::current(), whose);
    wire::Ids {
        real,
        effective,
        saved,
    }
}

fn change(whose: Whose, wanted: [Option<u32>; 3]) -> Result<(), Fault> {
    if wanted.contains(&Some(NO_ID)) {
        return Err(Fault::errno(Errno::INVAL));
    }
    let [real, effective, saved] = wanted;
    credentials::change_ids(task::current(), whose, Change::Each(real, effective, saved))
        .map_err(|_| Fault::errno(Errno::PERM))
}
