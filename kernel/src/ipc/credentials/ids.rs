//! Real, effective and saved ids: how a program lowers itself for a while
//! (docs/architecture/identity.md).
//!
//! [`Cred`] stays the one identity everything judges: its `uid` and `gid` are
//! the *effective* ids. Beside it each slot holds the ids and the capability
//! bits the task may come back to. They give nothing while they are held, and
//! only these calls read them:
//!
//! * a change may always pick among the ids the task has, and needs
//!   [`CAP_SETUID`] for any other. Uid 0 is never among the others: only a
//!   task that has it can keep it,
//! * an effective uid that leaves 0 puts the capability bits away; one that
//!   returns to 0 gets back what was put away, never more,
//! * once no id is 0 the bits are gone for good, as is everything held when
//!   another stamp ([`super::set`]) lands on the slot or the task starts a
//!   program ([`settle`], [`inherit_program`]).

use super::*;

/// The real, effective and saved id of a user or a group.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Ids {
    pub real: u32,
    pub effective: u32,
    pub saved: u32,
}

impl Ids {
    fn has(self, id: u32) -> bool {
        id == self.real || id == self.effective || id == self.saved
    }
}

/// What a slot may come back to, beside its [`Cred`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Held {
    real: (u32, u32),
    saved: (u32, u32),
    /// Capability bits put away while the effective uid is not 0.
    caps: u32,
}

impl Held {
    /// Nothing to come back to: every id is the effective one.
    pub(super) const fn nothing(cred: &Cred) -> Held {
        Held {
            real: (cred.uid, cred.gid),
            saved: (cred.uid, cred.gid),
            caps: 0,
        }
    }

    pub(super) fn drop_caps(&mut self, caps: u32) {
        self.caps &= !caps;
    }
}

/// Whose ids a change is about.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Whose {
    User,
    Group,
}

/// A change as the Linux calls phrase it; `None` leaves an id as it is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Change {
    /// `setuid`: every id with [`CAP_SETUID`], the effective one without.
    One(u32),
    /// `setreuid`: real and effective. The saved id follows the effective one
    /// unless only that one changed, to the real id.
    RealEffective(Option<u32>, Option<u32>),
    /// `setresuid`: real, effective, saved.
    Each(Option<u32>, Option<u32>, Option<u32>),
}

fn ids_in(cred: &Cred, held: &Held, whose: Whose) -> Ids {
    match whose {
        Whose::User => Ids {
            real: held.real.0,
            effective: cred.uid,
            saved: held.saved.0,
        },
        Whose::Group => Ids {
            real: held.real.1,
            effective: cred.gid,
            saved: held.saved.1,
        },
    }
}

/// The ids `change` asks for, or `None` when it names one this kind of change
/// may not take without privilege.
fn wanted(have: Ids, change: Change, privileged: bool) -> Option<Ids> {
    Some(match change {
        Change::One(id) if privileged => Ids {
            real: id,
            effective: id,
            saved: id,
        },
        // Linux's `setuid` takes the real or the saved id, and the effective
        // one is where the task is already.
        Change::One(id) => Ids {
            effective: id,
            ..have
        },
        Change::RealEffective(real, effective) => {
            // The saved id is not one `setreuid` may make the real one.
            let stays = |id| id == have.real || id == have.effective;
            if !privileged && !real.is_none_or(stays) {
                return None;
            }
            let next = effective.unwrap_or(have.effective);
            let follows = real.is_some() || effective.is_some_and(|id| id != have.real);
            Ids {
                real: real.unwrap_or(have.real),
                effective: next,
                saved: if follows { next } else { have.saved },
            }
        }
        Change::Each(real, effective, saved) => Ids {
            real: real.unwrap_or(have.real),
            effective: effective.unwrap_or(have.effective),
            saved: saved.unwrap_or(have.saved),
        },
    })
}

/// Judge and apply `change` to an entry; whether anything changed.
fn apply(
    (cred, held): &mut (Cred, Held),
    whose: Whose,
    change: Change,
) -> Result<bool, TransitionError> {
    let privileged = cred.has_cap(CAP_SETUID);
    let have = ids_in(cred, held, whose);
    let want = wanted(have, change, privileged).ok_or(TransitionError::NotPrivileged)?;
    for id in [want.real, want.effective, want.saved] {
        if have.has(id) {
            continue;
        }
        if !privileged {
            return Err(TransitionError::NotPrivileged);
        }
        if whose == Whose::User && id == 0 {
            return Err(TransitionError::Widening);
        }
    }
    if want == have {
        return Ok(false);
    }
    match whose {
        Whose::Group => {
            held.real.1 = want.real;
            held.saved.1 = want.saved;
            cred.gid = want.effective;
        }
        Whose::User => {
            held.real.0 = want.real;
            held.saved.0 = want.saved;
            cred.uid = want.effective;
            if have.has(0) && !want.has(0) {
                cred.caps = 0;
                held.caps = 0;
            } else if have.effective == 0 && want.effective != 0 {
                held.caps = core::mem::take(&mut cred.caps);
            } else if have.effective != 0 && want.effective == 0 {
                cred.caps = core::mem::take(&mut held.caps);
            }
        }
    }
    Ok(true)
}

/// Change the ids of the task in `slot`, as that task. A change and a refusal
/// are audited like any stamp; a call that changes nothing is neither.
pub fn change_ids(slot: usize, whose: Whose, change: Change) -> Result<(), TransitionError> {
    let (before, after, verdict) = {
        let mut table = CREDS.lock();
        let entry = table.get_mut(slot).ok_or(TransitionError::BadTarget)?;
        let before = entry.0;
        let verdict = apply(entry, whose, change);
        (before, entry.0, verdict)
    };
    if verdict == Ok(false) {
        return Ok(());
    }
    record_stamp(slot, slot, &before, verdict.err());
    verdict?;
    if (before.uid, before.gid) != (after.uid, after.gid) {
        landed(slot);
    }
    Ok(())
}

/// The ids of the task in `slot`.
pub fn ids_of(slot: usize, whose: Whose) -> Ids {
    let (cred, held) = entry_of(slot);
    ids_in(&cred, &held, whose)
}

/// Whether `sender` and `victim` are one user's for a signal, as in Linux:
/// the sender's real or effective uid is the victim's real or saved one. The
/// victim's *effective* uid does not count: a task that lowered itself for a
/// while is not thereby in the hands of the user it lowered itself to.
pub fn same_user(sender: usize, victim: usize) -> bool {
    let sender = ids_of(sender, Whose::User);
    let victim = ids_of(victim, Whose::User);
    [sender.real, sender.effective]
        .iter()
        .any(|id| *id == victim.real || *id == victim.saved)
}

/// Make the effective identity of the task in `slot` its only one. A program
/// it starts (`execve`) must not find a way up that the program before it kept
/// for itself: Linux would leave it the real id.
pub fn settle(slot: usize) {
    if let Some((cred, held)) = CREDS.lock().get_mut(slot) {
        *held = Held::nothing(cred);
    }
}

/// [`super::inherit`] for a child that starts as a program of its own rather
/// than as a copy of its parent: it gets the effective identity alone.
pub fn inherit_program(parent_slot: usize, child_slot: usize) {
    set(child_slot, of(parent_slot));
}
