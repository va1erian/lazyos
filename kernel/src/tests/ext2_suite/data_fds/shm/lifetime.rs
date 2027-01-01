//! Futex waiters and the owners of mutexes in shared memory, when the memory
//! or the process goes away under them.

use core::sync::atomic::{AtomicU64, Ordering};

use super::super::filemap::sys6;
use super::futex::{map, memfd, sleeper, wake, ELSEWHERE, FUTEX};
use super::*;
use crate::arch::time;
use crate::mem::AddressSpace;
use crate::process::linux::futex::test_hooks as hooks;
use crate::task::wait::WaitQueue;
use crate::task::WaitKind;

const WAIT: u64 = 0;
const WAKE_OP: u64 = 5;
const MAP_PRIVATE: u64 = 2;
const MAP_ANONYMOUS: u64 = 0x20;
const ETIMEDOUT: u64 = 110;
/// Private memory of the first process.
const OWN: u64 = BASE + 0x10_0000;

/// The address space [`waiter`] waits in, and what its call gave.
static SPACE: AtomicU64 = AtomicU64::new(0);
static RETURNED: AtomicU64 = AtomicU64::new(0);
const PENDING: u64 = u64::MAX;

/// A task of its own that sleeps in `FUTEX_WAIT` on the word at `BASE + 8`.
extern "C" fn waiter() -> ! {
    crate::arch::irq::disable();
    let (me, home) = (task::current(), mem::active_space());
    let enter = |space| {
        task::harness::lend_aspace(me, space);
        mem::switch_to(space);
    };
    enter(AddressSpace::from_raw(SPACE.load(Ordering::Acquire)));
    let got = sys6(FUTEX, [BASE + 8, WAIT, 7, 0, 0, 0]);
    enter(home);
    RETURNED.store(got, Ordering::Release);
    loop {
        crate::arch::irq::disable();
        PARKED.wait_ns(me, None);
    }
}

/// Where [`waiter`] goes when it is done.
static PARKED: WaitQueue = WaitQueue::new(WaitKind::Sleep);

/// Let the other tasks run until `done`.
fn give_way_until(done: impl Fn() -> bool) -> Result<(), String> {
    const LIMIT_NS: u64 = 10_000_000_000;
    let quiet = crate::tests::lines::Quiet::new(true);
    let start = time::monotonic_ns();
    let mut over = done();
    while !over && time::monotonic_ns() - start < LIMIT_NS {
        crate::arch::irq::enable();
        task::idle_ns(time::monotonic_ns() + 200_000);
        crate::arch::irq::disable();
        over = done();
    }
    quiet.restore();
    check!(over, "nothing happened");
    Ok(())
}

/// The whole path, parked and woken from another address space.
pub fn really_waits() -> Result<(), String> {
    let data = Data::new(0)?;
    let fd = object("real", 1)?;
    let (one, two) = (Space::new()?, Space::new()?);
    map(&one, BASE, MAP_SHARED, fd)?;
    map(&two, ELSEWHERE, MAP_SHARED, fd)?;
    for round in 0..50 {
        two.store(ELSEWHERE + 8, &7u32.to_le_bytes())?;
        SPACE.store(one.table.raw(), Ordering::Release);
        RETURNED.store(PENDING, Ordering::Release);
        let class = task::PriorityClass::Normal;
        let slot = task::kthread::spawn_kernel_thread("futexer", waiter, class)
            .map_err(|error| format!("spawn: {error}"))?;
        give_way_until(|| hooks::total() == 1)?;
        check!(RETURNED.load(Ordering::Acquire) == PENDING, "it returned");
        two.enter();
        check!(wake(ELSEWHERE + 12, 0) == 0, "round {round}: a neighbour");
        check!(wake(ELSEWHERE + 8, 0) == 1, "round {round}: no wake");
        give_way_until(|| RETURNED.load(Ordering::Acquire) != PENDING)?;
        let got = RETURNED.load(Ordering::Acquire);
        check!(got == 0, "round {round}: the wait gave {got:#x}");
        task::harness::finish(slot, 0);
        PARKED.notify_all();
        task::harness::reset();
    }
    // A wait that is over before it starts says so for shared memory too.
    one.enter();
    let past = [0u64; 2];
    let timed_out = sys6(FUTEX, [BASE + 8, WAIT, 7, past.as_ptr() as u64, 0, 0]);
    check!(errno(timed_out) == ETIMEDOUT, "gave {timed_out:#x}");
    finish("real", fd, one, two, data)
}

/// Let go of everything a case had.
fn finish(name: &str, fd: u64, one: Space, two: Space, data: Data) -> Result<(), String> {
    drop((one, two));
    close(fd);
    check!(shm_unlink(name) == 0, "shm_unlink");
    check!(hooks::total() == 0, "waiters leaked");
    data.check_clean()
}

/// `FUTEX_WAKE_OP` stores in one shared word and wakes on both.
pub fn wake_op() -> Result<(), String> {
    // Set the second word to 5; wake there too if it was 3.
    const SET_5_IF_3: u64 = (5 << 12) | 3;
    let data = Data::new(0)?;
    let fd = object("op", 1)?;
    let (one, two) = (Space::new()?, Space::new()?);
    map(&one, BASE, MAP_SHARED, fd)?;
    map(&two, ELSEWHERE, MAP_SHARED, fd)?;
    one.store(BASE + 64, &3u32.to_le_bytes())?;
    for want in [2, 1] {
        let slots = [sleeper()?, sleeper()?];
        one.enter();
        hooks::park_shared(slots[0], BASE);
        hooks::park_shared(slots[1], BASE + 64);
        two.touch(ELSEWHERE, true)?;
        two.enter();
        let words = [ELSEWHERE, WAKE_OP, 1, 1, ELSEWHERE + 64, SET_5_IF_3];
        let woken = sys6(FUTEX, words);
        check!(woken == want, "woke {woken:#x}, not {want}");
        slots.map(hooks::forget);
        task::harness::reset();
    }
    check!(one.load(BASE + 64, 4)? == 5u32.to_le_bytes(), "the store");
    finish("op", fd, one, two, data)
}

/// Another process empties the object and makes it anew: the waiter's page is
/// gone, its word is the same.
pub fn replaced_page() -> Result<(), String> {
    let data = Data::new(0)?;
    let fd = object("anew", 1)?;
    let (one, two) = (Space::new()?, Space::new()?);
    map(&one, BASE, MAP_SHARED, fd)?;
    map(&two, ELSEWHERE, MAP_SHARED, fd)?;
    for round in 0..100 {
        let slot = sleeper()?;
        one.enter();
        hooks::park_shared(slot, BASE + 8);
        check!(ftruncate(fd, 0) == 0, "ftruncate");
        check!(ftruncate(fd, PAGE_SIZE) == 0, "ftruncate back");
        two.store(ELSEWHERE + 8, b"anew")?;
        two.enter();
        check!(wake(ELSEWHERE + 8, 0) == 1, "round {round}: lost");
        task::harness::reset();
    }
    finish("anew", fd, one, two, data)
}

/// A waiter whose mapping another thread took away is nobody else's waiter,
/// whatever its memory is used for next.
pub fn stale_waiter() -> Result<(), String> {
    let data = Data::new(0)?;
    for round in 0..200 {
        for anonymous in [false, true] {
            let make = |name: &str| -> Result<u64, String> {
                if !anonymous {
                    return object(name, 1);
                }
                let fd = memfd(name);
                check!(ftruncate(fd, PAGE_SIZE) == 0, "ftruncate");
                Ok(fd)
            };
            let drop_it = |name: &str, fd: u64| {
                close(fd);
                anonymous || shm_unlink(name) == 0
            };
            let (one, two) = (Space::new()?, Space::new()?);
            let old = make("old")?;
            map(&one, BASE, MAP_SHARED, old)?;
            let slot = sleeper()?;
            one.enter();
            hooks::park_shared(slot, BASE + 8);
            check!(munmap(BASE, PAGE_SIZE) == 0, "munmap");
            check!(drop_it("old", old), "shm_unlink");
            let new = make("new")?;
            map(&two, ELSEWHERE, MAP_SHARED, new)?;
            let got = wake(ELSEWHERE + 8, 0);
            check!(got == 0, "round {round}, memfd {anonymous}: woke {got}");
            hooks::forget(slot);
            task::harness::reset();
            drop((one, two));
            check!(drop_it("new", new), "shm_unlink");
        }
    }
    data.check_clean()
}

/// A process that dies with a robust mutex in shared memory leaves it marked,
/// and the next in line awake. Nobody else's mutex changes.
pub fn robust_death() -> Result<(), String> {
    const WAITERS: u32 = 0x8000_0000;
    const OWNER_DIED: u32 = 0x4000_0000;
    let data = Data::new(0)?;
    let fd = object("robust", 1)?;
    let (one, two) = (Space::new()?, Space::new()?);
    map(&two, ELSEWHERE, MAP_SHARED, fd)?;
    map(&one, OWN, MAP_PRIVATE | MAP_ANONYMOUS, u64::MAX)?;
    for round in 0..200 {
        let (victim, next) = (sleeper()?, sleeper()?);
        let word = |tid: usize| (tid as u32 | WAITERS).to_le_bytes();
        // Two entries, each after its word: the victim's and another's. The
        // words are the other process's stores, so `one` has the page
        // read-only when it dies.
        two.store(ELSEWHERE + 32, &word(victim))?;
        two.store(ELSEWHERE + 64, &(BASE + 128).to_le_bytes())?;
        two.store(ELSEWHERE + 96, &word(next))?;
        two.store(ELSEWHERE + 128, &OWN.to_le_bytes())?;
        map(&one, BASE, MAP_SHARED, fd)?;
        let head = [BASE + 64, (-32i64) as u64, 0];
        for (index, value) in head.iter().enumerate() {
            one.store(OWN + 8 * index as u64, &value.to_le_bytes())?;
        }
        two.enter();
        hooks::park_shared(next, ELSEWHERE + 32);

        let home = task::aspace_of(victim).ok_or("no task")?;
        task::harness::lend_aspace(victim, one.table);
        task::linuxstate::with_extras_of(victim, |extras| extras.robust_head = OWN);
        // Killed from a process that has neither address space loaded.
        mem::switch_to(home);
        task::harness::finish(victim, 128 + 9);
        task::harness::lend_aspace(victim, home);
        check!(hooks::total() == 0, "round {round}: nobody was woken");
        let (mine, other) = (two.load(ELSEWHERE + 32, 4)?, two.load(ELSEWHERE + 96, 4)?);
        check!(
            mine == (WAITERS | OWNER_DIED).to_le_bytes(),
            "round {round}: {mine:x?}"
        );
        check!(other == word(next), "round {round}: another's {other:x?}");
        task::harness::reset();
    }
    finish("robust", fd, one, two, data)
}
