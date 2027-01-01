//! Robust mutexes in shared memory whose owner's process is ended from outside:
//! the dead thread's list is walked through its page tables.

use super::super::filemap::{MAP_PRIVATE, PROT_READ};
use super::futex::{map, sleeper, ELSEWHERE};
use super::lifetime::finish;
use super::*;
use crate::process::linux::futex::test_hooks as hooks;
use crate::process::linux::robust::release_dead;

const MAP_ANONYMOUS: u64 = 0x20;
/// Private memory of the process that dies, where its list starts.
const OWN: u64 = BASE + 0x10_0000;
const WAITERS: u32 = 0x8000_0000;
const OWNER_DIED: u32 = 0x4000_0000;
/// How far each word is before its list entry.
const OFFSET: u64 = (-32i64) as u64;
const KILLED: u64 = 128 + 9;

/// Two processes with one object, and private memory of the first.
struct Pair {
    data: Data,
    fd: u64,
    one: Space,
    two: Space,
}

impl Pair {
    fn new() -> Result<Pair, String> {
        let data = Data::new(0)?;
        let fd = object("robust", 1)?;
        let (one, two) = (Space::new()?, Space::new()?);
        map(&one, BASE, MAP_SHARED, fd)?;
        map(&two, ELSEWHERE, MAP_SHARED, fd)?;
        map(&one, OWN, MAP_PRIVATE | MAP_ANONYMOUS, u64::MAX)?;
        Ok(Pair { data, fd, one, two })
    }

    /// The first process's list head: its first entry and the pending one.
    fn head(&self, first: u64, pending: u64) -> Result<(), String> {
        for (index, value) in [first, OFFSET, pending].iter().enumerate() {
            self.one
                .store(OWN + 8 * index as u64, &value.to_le_bytes())?;
        }
        Ok(())
    }

    /// Put `value` in the word `at` bytes into the object, as the other process.
    fn set(&self, at: u64, value: u32) -> Result<(), String> {
        self.two.store(ELSEWHERE + at, &value.to_le_bytes())
    }

    fn get(&self, at: u64) -> Result<u32, String> {
        let bytes = self.two.load(ELSEWHERE + at, 4)?;
        let bytes = bytes.try_into().map_err(|_| "four bytes")?;
        Ok(u32::from_le_bytes(bytes))
    }

    /// A list of two: the word at 32, which `tid` holds, and the one at 96,
    /// which `other` does; both with waiters.
    fn holding(&self, tid: usize, other: usize) -> Result<(), String> {
        self.set(32, tid as u32 | WAITERS)?;
        self.set(96, other as u32 | WAITERS)?;
        let links = [(64, BASE + 128), (128, OWN)];
        for (at, next) in links {
            self.two.store(ELSEWHERE + at, &next.to_le_bytes())?;
        }
        // A fresh mapping: the first process only read the page since.
        map(&self.one, BASE, MAP_SHARED, self.fd)?;
        self.head(BASE + 64, 0)
    }

    /// Park a task of the other process on the word at `at`.
    fn wait_at(&self, slot: usize, at: u64) {
        self.two.enter();
        hooks::park_shared(slot, ELSEWHERE + at);
    }

    /// The word at 32 was given up and its waiter woken; the other was not.
    fn check_released(&self, other: usize, what: &str) -> Result<(), String> {
        check!(hooks::total() == 0, "{what}: nobody was woken");
        let (mine, theirs) = (self.get(32)?, self.get(96)?);
        check!(mine == WAITERS | OWNER_DIED, "{what}: {mine:#x}");
        check!(theirs == other as u32 | WAITERS, "{what}: {theirs:#x}");
        Ok(())
    }

    fn end(self) -> Result<(), String> {
        finish("robust", self.fd, self.one, self.two, self.data)
    }
}

/// Make `slot` a thread of `one` with the list at [`OWN`].
fn enlist(slot: usize, one: &Space) {
    task::harness::lend_aspace(slot, one.table);
    task::linuxstate::with_extras_of(slot, |extras| extras.robust_head = OWN);
}

/// Killed from a process that has neither address space loaded: the mutex is
/// marked and the next in line awake. Nobody else's mutex changes.
pub fn death() -> Result<(), String> {
    let pair = Pair::new()?;
    for round in 0..200 {
        let (victim, next) = (sleeper()?, sleeper()?);
        let home = task::aspace_of(victim).ok_or("no task")?;
        pair.holding(victim, next)?;
        pair.wait_at(next, 32);
        enlist(victim, &pair.one);
        mem::switch_to(home);
        task::harness::finish(victim, KILLED);
        task::harness::lend_aspace(victim, home);
        pair.check_released(next, &format!("round {round}"))?;
        task::harness::reset();
    }
    pair.end()
}

/// The timer's sweep ends a task and leaves the rest for later. Whoever comes
/// next, its parent or an `execve` of the process, releases first.
pub fn swept() -> Result<(), String> {
    let pair = Pair::new()?;
    for round in 0..200 {
        let (victim, next) = (sleeper()?, sleeper()?);
        let (parent, keeper) = (sleeper()?, sleeper()?);
        let home = task::aspace_of(victim).ok_or("no task")?;
        pair.holding(victim, next)?;
        pair.wait_at(next, 32);
        enlist(victim, &pair.one);
        // Another finished thread, so that the reap does not free the space.
        task::harness::lend_aspace(keeper, pair.one.table);
        task::harness::set_parent(victim, parent);
        mem::switch_to(home);
        task::harness::finish_in_sweep(keeper, KILLED);
        task::harness::finish_in_sweep(victim, KILLED);
        check!(hooks::total() == 1, "round {round}: the sweep woke");
        if round % 2 == 0 {
            task::release_robust_in(pair.one.table);
            task::harness::lend_aspace(victim, home);
        } else {
            task::harness::switch_current(parent);
            let reaped = task::reap_child();
            task::harness::switch_current(task::KERNEL_TASK);
            check!(reaped.is_some(), "round {round}: no child to reap");
        }
        pair.check_released(next, &format!("round {round}"))?;
        task::harness::lend_aspace(keeper, home);
        task::harness::reset();
    }
    pair.end()
}

/// All dead threads of a process together have one list's worth of work done
/// for them.
pub fn many_lists() -> Result<(), String> {
    use crate::process::linux::robust::ROBUST_LIST_LIMIT;
    let pair = Pair::new()?;
    task::register_bumps(pair.one.table, OWN, OWN);
    let tids = [sleeper()?, sleeper()?];
    let home = task::aspace_of(tids[0]).ok_or("no task")?;
    for (tid, want) in tids.into_iter().zip([OWNER_DIED, tids[1] as u32]) {
        // A ring takes all there is; its one word is held by this thread.
        pair.set(32, tid as u32)?;
        pair.two.store(ELSEWHERE + 64, &(BASE + 64).to_le_bytes())?;
        map(&pair.one, BASE, MAP_SHARED, pair.fd)?;
        pair.head(BASE + 64, 0)?;
        enlist(tid, &pair.one);
        mem::switch_to(home);
        task::harness::finish(tid, KILLED);
        task::harness::lend_aspace(tid, home);
        let word = pair.get(32)?;
        check!(word == want, "{word:#x} after {ROBUST_LIST_LIMIT} entries");
    }
    // A child is another process, with a budget of its own.
    let parent = sleeper()?;
    task::harness::lend_aspace(parent, pair.one.table);
    task::harness::switch_current(parent);
    let child = task::spawn_fork();
    task::harness::switch_current(task::KERNEL_TASK);
    let table = child.ok().and_then(task::aspace_of).ok_or("no child")?;
    let left = [pair.one.table, table].map(task::robust_left);
    check!(left == [0, ROBUST_LIST_LIMIT], "budgets {left:?}");
    task::harness::lend_aspace(parent, home);
    task::harness::reset();
    for space in [pair.one.table, table] {
        task::forget_bumps(space);
    }
    drop(pair.one.child(table));
    pair.end()
}

/// A process that becomes a native program waits for it under its old pid. Its
/// mutexes do not wait with it.
pub fn native_exec() -> Result<(), String> {
    use crate::process::linux::native::stand_in_for;
    let pair = Pair::new()?;
    let (caller, next, program) = (sleeper()?, sleeper()?, sleeper()?);
    let home = task::aspace_of(caller).ok_or("no task")?;
    pair.holding(caller, next)?;
    pair.wait_at(next, 32);
    enlist(caller, &pair.one);
    // Over already, or this case would park.
    task::harness::set_parent(program, caller);
    task::harness::finish(program, 7);
    task::harness::switch_current(caller);
    pair.one.enter();
    let status = stand_in_for(program);
    task::harness::switch_current(task::KERNEL_TASK);
    task::harness::lend_aspace(caller, home);
    check!(status == 7, "the program's status is {status}");
    pair.check_released(next, "native program")?;
    task::harness::reset();
    pair.end()
}

/// Killed between two steps of a lock or unlock: the word is free and somebody
/// may be owed a wake.
pub fn pending() -> Result<(), String> {
    let pair = Pair::new()?;
    let (victim, next) = (sleeper()?, sleeper()?);
    let cases = [
        ("free", 0, 0, 0),
        ("free after a death", OWNER_DIED, OWNER_DIED, 0),
        (
            "the same, wanted",
            WAITERS | OWNER_DIED,
            WAITERS | OWNER_DIED,
            0,
        ),
        ("taken", victim as u32, OWNER_DIED, 1),
        (
            "taken, wanted",
            victim as u32 | WAITERS,
            WAITERS | OWNER_DIED,
            0,
        ),
        ("another's", next as u32 | WAITERS, next as u32 | WAITERS, 1),
    ];
    for (what, before, after, left) in cases {
        pair.set(32, before)?;
        pair.head(OWN, BASE + 64)?;
        pair.wait_at(next, 32);
        release_dead(pair.one.table, victim, OWN, 10);
        let (word, waiting) = (pair.get(32)?, hooks::total());
        check!(
            word == after && waiting == left,
            "{what}: {word:#x}, {waiting} waiting"
        );
        hooks::forget(next);
    }
    task::harness::reset();
    pair.end()
}

/// Whatever a program leaves as its list ends the walk quietly, and nothing
/// it may not write changes.
pub fn bad_lists() -> Result<(), String> {
    let pair = Pair::new()?;
    let tid = 77;
    let walk = |head| release_dead(pair.one.table, tid, head, 100);
    // No list, no memory, the kernel's memory, no address at all.
    let kernel = crate::mem::phys_view(crate::mem::PhysAddr::new(0), 8) as u64;
    let nowhere = [OWN + 1, OWN - PAGE_SIZE, kernel, 1 << 47, u64::MAX - 7, 8];
    for bad in nowhere {
        walk(bad);
        for (first, pending) in [(bad, 0), (OWN, bad), (bad, bad)] {
            pair.head(first, pending)?;
            walk(OWN);
        }
    }
    // A ring that never comes back to the head, through a word that is held.
    pair.set(32, tid as u32)?;
    let entry = (BASE + 64).to_le_bytes();
    pair.two.store(ELSEWHERE + 64, &entry)?;
    pair.head(BASE + 64, 0)?;
    walk(OWN);
    check!(pair.get(32)? == OWNER_DIED, "a ring");
    check!(walk(OWN) == 100, "a ring has an end");
    // An entry marked as priority inheritance is passed over, not the end.
    pair.set(32, tid as u32)?;
    pair.set(96, tid as u32)?;
    pair.two
        .store(ELSEWHERE + 64, &(BASE + 128).to_le_bytes())?;
    pair.two.store(ELSEWHERE + 128, &OWN.to_le_bytes())?;
    pair.head(BASE + 64 + 1, 0)?;
    check!(walk(OWN) == 2, "two entries");
    let words = (pair.get(32)?, pair.get(96)?);
    check!(words == (tid as u32, OWNER_DIED), "marked: {words:x?}");
    // A word in private memory, which nobody is left to see.
    pair.one.store(OWN + 32, &(tid as u32).to_le_bytes())?;
    pair.one.store(OWN + 64, &OWN.to_le_bytes())?;
    pair.head(OWN + 64, 0)?;
    walk(OWN);
    let kept = pair.one.load(OWN + 32, 4)?;
    check!(kept == (tid as u32).to_le_bytes(), "a private word");
    // A word the program could only read.
    pair.set(32, tid as u32)?;
    pair.one.enter();
    let flags = MAP_SHARED | MAP_FIXED;
    let got = mmap(BASE, PAGE_SIZE, PROT_READ, flags, pair.fd, 0);
    check!(got == BASE, "mmap returned {got:#x}");
    pair.one.touch(BASE, false)?;
    pair.head(OWN, BASE + 64)?;
    walk(OWN);
    let word = pair.get(32)?;
    check!(word == tid as u32, "a read-only word: {word:#x}");
    pair.end()
}
