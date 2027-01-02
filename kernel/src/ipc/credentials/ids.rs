//! Real, effective and saved ids: how a program lowers itself for a while
//! (docs/architecture/identity.md).
//!
//! [`Cred`] stays the one identity everything judges: its `uid` and `gid` are
//! the *effective* ids. Beside it each slot holds the ids and the capability
//! bits the task may come back to. Files and services never ask for them;
//! `access`, signals ([`same_user`]), quotas ([`super::payer_of`]) and what
//! others see of a process ([`seen_by`]) do. The rules:
//!
//! * a change may always pick among the ids the task has, and needs
//!   [`CAP_SETUID`] for any other. Uid 0 is never among the others: only a
//!   task that has it can keep it,
//! * an effective uid that leaves 0 puts the capability bits away; one that
//!   returns to 0 gets back what was put away, never more,
//! * the id a task started with is its *home* for as long as it is one of the
//!   three: that user pays for what the task uses ([`super::payer_of`]), and
//!   leaving it is the lasting change that the audit ring always gets,
//! * once no id is 0 the bits are gone for good, as is everything held when
//!   another stamp ([`super::set`]) lands on the slot or the task starts a
//!   program ([`settle`], [`inherit_program`]).

use super::*;
use crate::ipc::audit;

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
    /// One of the three each, always: where the task is coming back to.
    home: (u32, u32),
    /// Capability bits put away while the effective uid is not 0.
    caps: u32,
}

impl Held {
    /// Nothing to come back to: every id is the effective one.
    pub(super) const fn nothing(cred: &Cred) -> Held {
        Held {
            real: (cred.uid, cred.gid),
            saved: (cred.uid, cred.gid),
            home: (cred.uid, cred.gid),
            caps: 0,
        }
    }

    pub(super) fn payer(&self) -> u32 {
        self.home.0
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

pub(super) fn ids_in(cred: &Cred, held: &Held, whose: Whose) -> Ids {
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
        // Not the effective id, if that is neither: `setuid` must not seem to
        // have given up ids it left.
        Change::One(id) if id != have.real && id != have.saved => return None,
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
            if !want.has(held.home.1) {
                held.home.1 = want.effective;
            }
        }
        Whose::User => {
            held.real.0 = want.real;
            held.saved.0 = want.saved;
            cred.uid = want.effective;
            if !want.has(held.home.0) {
                held.home.0 = want.effective;
            }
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

/// The audit reason for a change from `before` to `after`, and whether it is an
/// everyday one, which leaves the task its home: a server that lowers itself
/// around each request must not push the refusals out of the ring.
fn judged(before: &(Cred, Held), after: &(Cred, Held)) -> (u32, bool) {
    let (left, now) = (before.1.home, after.1.home);
    if left != now {
        let root = left.0 == 0 && now.0 != 0;
        let code = if root {
            reason::IDS_GAVE_UP_ROOT
        } else {
            reason::IDS_CHANGED
        };
        (code, false)
    } else if before.0.uid != 0 && after.0.uid == 0 {
        (reason::IDS_RETURNED, true)
    } else {
        (reason::IDS_MOVED, true)
    }
}

/// Change the ids of the task in `slot`, as that task. A refusal and a lasting
/// change are audited like any stamp, an everyday move only while tracing.
pub fn change_ids(slot: usize, whose: Whose, change: Change) -> Result<(), TransitionError> {
    let (before, after, verdict) = {
        let mut table = CREDS.lock();
        let entry = table.get_mut(slot).ok_or(TransitionError::BadTarget)?;
        let before = *entry;
        let verdict = apply(entry, whose, change);
        (before, *entry, verdict)
    };
    let (code, everyday) = match verdict {
        Ok(false) => return Ok(()),
        Ok(true) => judged(&before, &after),
        Err(error) => (error.reason_code(), false),
    };
    if !everyday || audit::trace() {
        record_stamp(slot, slot, &before.0, verdict.is_ok(), code);
    }
    verdict?;
    if before.1.payer() != after.1.payer() {
        crate::quota::cpu::forget_slot(slot);
    }
    if (before.0.uid, before.0.gid) != (after.0.uid, after.0.gid) {
        landed(slot);
    }
    hand_on(slot);
    Ok(())
}

/// The task in `slot` got other ids. If it goes on for its finished leader, that
/// one gets them too: a signal to the pid is judged by the leader's.
pub(super) fn hand_on(slot: usize) {
    if let Some(leader) = crate::task::family::led_by(slot) {
        super::inherit(slot, leader);
    }
}

/// The ids of the task in `slot`.
pub fn ids_of(slot: usize, whose: Whose) -> Ids {
    let (cred, held) = entry_of(slot);
    ids_in(&cred, &held, whose)
}

/// What the task `viewer` may see of the one in `slot`, read at one moment: its
/// user and group ids, and whether both are one user's ([`same_user`]).
pub fn seen_by(viewer: usize, slot: usize) -> (Ids, Ids, bool) {
    let root = (Cred::ROOT, Held::nothing(&Cred::ROOT));
    let (viewer, (cred, held)) = {
        let table = CREDS.lock();
        let entry = |slot: usize| table.get(slot).copied().unwrap_or(root);
        (entry(viewer), entry(slot))
    };
    let user = ids_in(&cred, &held, Whose::User);
    let viewer = ids_in(&viewer.0, &viewer.1, Whose::User);
    let group = ids_in(&cred, &held, Whose::Group);
    (user, group, one_user(viewer, user))
}

/// Whether `sender` and `victim` are one user's for a signal, as in Linux:
/// the sender's real or effective uid is the victim's real or saved one. The
/// victim's *effective* uid does not count: a task that lowered itself for a
/// while is not thereby in the hands of the user it lowered itself to.
pub fn same_user(sender: usize, victim: usize) -> bool {
    one_user(ids_of(sender, Whose::User), ids_of(victim, Whose::User))
}

fn one_user(sender: Ids, victim: Ids) -> bool {
    [sender.real, sender.effective]
        .iter()
        .any(|id| *id == victim.real || *id == victim.saved)
}

/// Make the effective identity of the task in `slot` its only one. A program
/// it starts (`execve`) must not find a way up that the program before it kept
/// for itself: Linux would leave it the real id.
pub fn settle(slot: usize) {
    if let Some((before, after)) = let_go(slot) {
        record_settled(slot, slot, &before, &after);
    }
}

/// [`settle`] for a process whose last thread `slot` started a program as a
/// child and only waits for it from here on, under the program's pid: `leader`,
/// the slot that holds the pid (another one if the leader ended first), becomes
/// the program's user's too. The child's record ([`inherit_program`]) stands for
/// both.
pub fn settle_process(slot: usize, leader: usize) {
    let_go(slot);
    if leader != slot {
        inherit(slot, leader);
    }
}

/// Drop what `slot` could come back to; its entry before and after.
fn let_go(slot: usize) -> Option<((Cred, Held), (Cred, Held))> {
    let (before, after) = {
        let mut table = CREDS.lock();
        let entry = table.get_mut(slot)?;
        let before = *entry;
        entry.1 = Held::nothing(&entry.0);
        (before, *entry)
    };
    if before.1.payer() != after.1.payer() {
        crate::quota::cpu::forget_slot(slot);
    }
    Some((before, after))
}

/// [`super::inherit`] for a child that starts as a program of its own rather
/// than as a copy of its parent: it gets the effective identity alone.
pub fn inherit_program(parent_slot: usize, child_slot: usize) {
    let parent = entry_of(parent_slot);
    set(child_slot, parent.0);
    let child = (parent.0, Held::nothing(&parent.0));
    record_settled(parent_slot, child_slot, &parent, &child);
}

/// Record that the program in `target` starts without the home its maker has.
fn record_settled(actor: usize, target: usize, before: &(Cred, Held), after: &(Cred, Held)) {
    let (code, everyday) = judged(before, after);
    if !everyday {
        record_stamp(actor, target, &before.0, true, code);
    }
}
