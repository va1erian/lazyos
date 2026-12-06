//! `logind`'s login records on the central broker (issue #307): the retained
//! `system/events/login/session/<id>` record and `system/events/login/end`.
//! `init` learns each session's owner from them (`init/sessions.rs`) and ends
//! a session's tasks on its end (`init/logout.rs`). Split out of
//! `graphical.rs` for the file-size budget.

use alloc::format;
use alloc::string::String;
use user::central;
use user::messenger::{accounts, logind};

/// Publish the retained `system/events/login/session/<id>` record; whether
/// the broker took it. It carries the account's home, so `init` can give the
/// session's apps their environment without looking the account up again
/// (issue #508).
pub fn publish_session(
    bus: &mut Option<central::Publisher>,
    account: &accounts::UserRecord,
    session: u64,
    pid: u64,
    state: &str,
) -> bool {
    if let Some(bus) = bus.as_mut() {
        let record = logind::wire::LoginSession {
            user: account.name.clone(),
            uid: account.uid,
            pid,
            state: String::from(state),
            home: account.home.clone(),
        };
        let id = format!("{session}");
        return logind::wire::publish_system_events_login_session(bus, &id, &record).is_ok();
    }
    false
}

/// Publish `system/events/login/end` for `session`; whether the broker took
/// it (`init` stops the session's tasks on it).
pub fn publish_end(
    bus: &mut Option<central::Publisher>,
    account: &accounts::UserRecord,
    session: u64,
    status: u64,
) -> bool {
    let Some(bus) = bus.as_mut() else {
        return false;
    };
    let event = logind::wire::LoginEnd {
        user: account.name.clone(),
        uid: account.uid,
        session,
        status,
    };
    logind::wire::publish_system_events_login_end(bus, &event).is_ok()
}
