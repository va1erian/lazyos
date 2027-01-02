//! The POSIX timer calls (`timer_create` and friends) over the shared table.

use super::{changed, with_table, Caller, Clock, Error, Kind, Notify, Reading, Start, Timer};
use super::{MAX_POSIX_PER_PROCESS, MAX_POSIX_PER_UID};
use crate::mem::AddressSpace;

/// `timer_create`: a disarmed POSIX timer of process `aspace`; its id.
pub fn create(
    aspace: AddressSpace,
    owner: usize,
    caller: Caller,
    notify: Notify,
    signo: u8,
    value: Option<u64>,
    clock: Clock,
) -> Result<i32, Error> {
    with_table(|table| {
        let mine = table
            .timers
            .iter()
            .filter(|t| t.used && t.aspace == aspace && t.kind == Kind::Posix)
            .count();
        if mine >= MAX_POSIX_PER_PROCESS {
            return Err(Error::NoSpace);
        }
        // Root has no cap, as in the quotas, also while lowered.
        if !caller.privileged && caller.uid != 0 {
            let theirs = table
                .timers
                .iter()
                .filter(|t| t.used && t.uid == caller.uid && t.kind == Kind::Posix)
                .count();
            if theirs >= MAX_POSIX_PER_UID {
                return Err(Error::NoSpace);
            }
        }
        // The lowest id not in use, like Linux's per-process idr.
        let id = (0..)
            .find(|&id| table.find(aspace, Kind::Posix, id).is_none())
            .ok_or(Error::NoSpace)?;
        table.alloc(Timer {
            kind: Kind::Posix,
            aspace,
            id,
            owner,
            notify,
            signo,
            // Without a sigevent the value is the timer's id (Linux).
            value: value.unwrap_or(id as u64),
            clock,
            uid: caller.uid,
            min_interval_ns: caller.min_interval_ns(),
            ..Timer::EMPTY
        })?;
        Ok(id)
    })
}

/// `timer_settime`: let timer `id` expire at `start`, and then every
/// `interval_ns`. Returns what it read before, at `now_ns` of its clock.
pub fn settime(
    aspace: AddressSpace,
    id: i32,
    now_ns: u64,
    start: Start,
    interval_ns: u64,
) -> Result<Reading, Error> {
    let old = with_table(|table| {
        let index = table
            .find(aspace, Kind::Posix, id)
            .ok_or(Error::NoSuchTimer)?;
        let old = table.timers[index].reading(now_ns);
        table.timers[index].on_wall = matches!(start, Start::AtWall(_));
        match start {
            Start::Never => {
                table.disarm(index);
                table.timers[index].interval_ns = 0;
            }
            Start::At(deadline) => table.arm(index, deadline.into(), 0, interval_ns),
            Start::AtWall(deadline) => table.arm(index, deadline, 0, interval_ns),
        }
        Ok(old)
    })?;
    changed();
    Ok(old)
}

/// The clock timer `id` was created on.
pub fn clock_of(aspace: AddressSpace, id: i32) -> Result<Clock, Error> {
    with_table(|table| {
        let index = table
            .find(aspace, Kind::Posix, id)
            .ok_or(Error::NoSuchTimer)?;
        Ok(table.timers[index].clock)
    })
}

/// `timer_gettime`.
pub fn gettime(aspace: AddressSpace, id: i32, now_ns: u64) -> Result<Reading, Error> {
    with_table(|table| {
        let index = table
            .find(aspace, Kind::Posix, id)
            .ok_or(Error::NoSuchTimer)?;
        Ok(table.timers[index].reading(now_ns))
    })
}

/// `timer_getoverrun`: the periods that the last signal stands for beside its own,
/// and those that got none since. Periods not looked at yet are in the next count.
pub fn overrun(aspace: AddressSpace, id: i32) -> Result<u32, Error> {
    with_table(|table| {
        let index = table
            .find(aspace, Kind::Posix, id)
            .ok_or(Error::NoSuchTimer)?;
        let timer = &table.timers[index];
        let counted = timer.overrun_last.saturating_add(timer.overrun);
        Ok(counted.min(i32::MAX as u32))
    })
}

/// `timer_delete`.
pub fn delete(aspace: AddressSpace, id: i32) -> Result<(), Error> {
    with_table(|table| {
        let index = table
            .find(aspace, Kind::Posix, id)
            .ok_or(Error::NoSuchTimer)?;
        table.free(index);
        Ok(())
    })?;
    changed();
    Ok(())
}
