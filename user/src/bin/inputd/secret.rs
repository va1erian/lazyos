//! Sessions whose keys are secrets: those of the programs that take a
//! password, the login screen (`_greeter`) and elevation (`_elev`), known
//! by the uid the kernel stamped on their `Open`. While one has the
//! keyboard, the `trace=1` evidence lines (`trace.rs`) say a key was typed
//! but never which: AGENTS.md, "never put a secret in a trace". Delivery
//! is unchanged; the key still reaches the session.

use alloc::vec::Vec;

use user::messenger::logind::GREETER_UID;

/// Whether a program running as `uid` takes passwords.
pub(super) fn takes_secrets(uid: u32) -> bool {
    uid == GREETER_UID || uid == accountdb::ELEVD_UID
}

/// The open sessions of the programs that take passwords (a handful at
/// most: the router bounds the sessions, and these are a few of them).
#[derive(Default)]
pub(super) struct SecretSessions(Vec<u64>);

impl SecretSessions {
    /// Remember `session` if its owner, `uid`, takes passwords.
    pub(super) fn note(&mut self, session: u64, uid: u32) {
        if takes_secrets(uid) && !self.0.contains(&session) {
            self.0.push(session);
        }
    }

    /// `session` is gone.
    pub(super) fn forget(&mut self, session: u64) {
        self.0.retain(|&held| held != session);
    }

    /// Whether the session with the keyboard, if any, is one of them.
    pub(super) fn holds(&self, focused: Option<u64>) -> bool {
        focused.is_some_and(|session| self.0.contains(&session))
    }
}
