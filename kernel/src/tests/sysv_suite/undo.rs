//! `SEM_UNDO`: what a process took, it gives back when it ends.

use super::*;

/// `ops` by a process of its own, which then ends.
fn by_another(id: u64, ops: &[(u16, i16, u16)]) -> Result<Result<u64, u64>, String> {
    let bytes = op_bytes(ops);
    let args = [id, bytes.as_ptr() as u64, ops.len() as u64];
    beside(SEMOP, &args, |_| Ok(()))
}

fn value(id: u64, index: u64) -> Result<u64, u64> {
    semctl(id, index, GETVAL, 0)
}

/// The lock of a process that dies with it held is free again, and who waited
/// has it.
pub fn process_ends() -> Result<(), String> {
    world(|| {
        let id = new_set(2)?;
        check!(semctl(id, 0, SETVAL, 1) == Ok(0), "SETVAL");
        let ops = op_bytes(&[(0, -1, SEM_UNDO), (1, 1, 0)]);
        let args = [id, ops.as_ptr() as u64, 2];
        let got = beside(SEMOP, &args, |_| {
            give_way_until("the lock", || value(id, 0) == Ok(0))?;
            check!(
                semop(id, &[(0, -1, SEM_NOWAIT)]) == Err(EAGAIN),
                "two locks"
            );
            check!(sem::undo_entries() == 1, "nothing to undo");
            Ok(())
        })?;
        check!(got == Ok(0), "semop: {got:?}");
        check!(value(id, 0) == Ok(1), "the lock is lost");
        check!(value(id, 1) == Ok(1), "undone unasked");
        check!(sem::undo_entries() == 0, "still to undo");

        // One takes the lock, one waits for it; the first ends.
        let taken = by_another(id, &[(0, -1, SEM_UNDO)])?;
        check!(taken == Ok(0) && value(id, 0) == Ok(1), "again: {taken:?}");
        Ok(())
    })
}

pub fn edges() -> Result<(), String> {
    world(|| {
        let id = new_set(2)?;
        // What it gave is taken again, as far as there is.
        check!(by_another(id, &[(0, 5, SEM_UNDO)])? == Ok(0), "give");
        check!(value(id, 0) == Ok(0), "{:?} left", value(id, 0));
        let ops = op_bytes(&[(0, 5, SEM_UNDO)]);
        let args = [id, ops.as_ptr() as u64, 1];
        let given = || value(id, 0) == Ok(5);
        let got = beside(SEMOP, &args, |_| {
            give_way_until("the gift", given)?;
            check!(semop(id, &[(0, -3, 0)]) == Ok(0), "use it");
            Ok(())
        })?;
        check!(got == Ok(0) && value(id, 0) == Ok(0), "below zero");
        // A value that is set is not changed by what was before.
        let got = beside(SEMOP, &args, |_| {
            give_way_until("the gift", given)?;
            check!(semctl(id, 0, SETVAL, 9) == Ok(0), "SETVAL");
            check!(sem::undo_entries() == 0, "it is not forgotten");
            Ok(())
        })?;
        check!(got == Ok(0) && value(id, 0) == Ok(9), "{:?}", value(id, 0));
        // Back and forth is nothing to undo.
        let both = [(1, 4, SEM_UNDO), (1, -4, SEM_UNDO)];
        check!(semop(id, &both) == Ok(0), "both");
        check!(sem::undo_entries() == 0, "an entry of nothing");
        // No more than a value can hold is kept to undo.
        let most = (1, i16::MAX, SEM_UNDO);
        check!(semop(id, &[most, (1, -i16::MAX, 0)]) == Ok(0), "the most");
        check!(semop(id, &[(1, 1, SEM_UNDO)]) == Err(ERANGE), "one more");
        check!(value(id, 1) == Ok(0), "the one more was done");
        // A removed set has nothing to undo.
        check!(semctl(id, 0, RMID, 0) == Ok(0), "remove");
        check!(sem::undo_entries() == 0, "the set left entries");
        Ok(())
    })
}

/// The timer's sweep ends a process and leaves the rest for later: its parent
/// comes first and gives back.
pub fn swept() -> Result<(), String> {
    world(|| {
        let id = new_set(1)?;
        check!(semctl(id, 0, SETVAL, 1) == Ok(0), "SETVAL");
        for round in 0..50 {
            let spawn = || task::spawn_fork().map_err(|error| format!("spawn: {error}"));
            let (victim, parent) = (spawn()?, spawn()?);
            task::harness::set_parent(victim, parent);
            task::harness::switch_current(victim);
            let took = semop(id, &[(0, -1, SEM_UNDO)]);
            task::harness::switch_current(task::KERNEL_TASK);
            check!(took == Ok(0), "round {round}: {took:?}");
            task::harness::finish_in_sweep(victim, 9);
            // Not by a system call, which would do what the sweep left.
            let now = sem::read(Id::ROOT, id as i32).map(|all| all[0].value);
            check!(now == Ok(0), "round {round}: the sweep gave it back");
            task::harness::switch_current(parent);
            let reaped = task::reap_child();
            task::harness::switch_current(task::KERNEL_TASK);
            check!(reaped.is_some(), "round {round}: no child to reap");
            check!(value(id, 0) == Ok(1), "round {round}: lost");
            task::harness::reset();
        }
        Ok(())
    })
}
