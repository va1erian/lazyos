//! A futex word in shared memory is one word for every process that maps it,
//! at whatever address; a private call keeps to its own address space.

use super::super::filemap::{sys6, MAP_PRIVATE};
use super::*;
use crate::process::linux::futex::test_hooks as hooks;

pub(super) const FUTEX: u64 = 202;
pub(super) const WAKE: u64 = 1;
const CMP_REQUEUE: u64 = 4;
pub(super) const PRIVATE: u64 = 128;
const SYS_MEMFD_CREATE: u64 = 319;
const MAP_ANONYMOUS: u64 = 0x20;
const ALL: u64 = i32::MAX as u64;
/// Where the second process maps the object.
pub(super) const ELSEWHERE: u64 = BASE + 0x40_0000;

pub(super) fn wake(uaddr: u64, flags: u64) -> u64 {
    sys6(FUTEX, [uaddr, WAKE | flags, ALL, 0, 0, 0])
}

pub(super) fn memfd(name: &str) -> u64 {
    path_call(SYS_MEMFD_CREATE, name, 0)
}

/// A task that only ever waits.
pub(super) fn sleeper() -> Result<usize, String> {
    task::spawn_thread("futex", process::USER_STACK_TOP, 0, 0)
        .map_err(|error| format!("spawn: {error}"))
}

pub(super) fn map(space: &Space, at: u64, flags: u64, fd: u64) -> Result<(), String> {
    space.enter();
    let got = mmap(at, PAGE_SIZE, RW, flags | MAP_FIXED, fd, 0);
    check!(got == at, "mmap returned {got:#x}");
    // The kernel reads the word itself here, without the fault handler.
    space.touch(at, false)
}

/// Park a waiter of `one` on the word at `BASE + 8`, and say how many of
/// `two`'s wakes at `at` reach it.
fn reaches(one: &Space, two: &Space, at: u64, flags: u64) -> Result<u64, String> {
    let slot = sleeper()?;
    one.enter();
    hooks::park_shared(slot, BASE + 8);
    two.enter();
    let woken = wake(at, flags);
    hooks::forget(slot);
    task::harness::reset();
    Ok(woken)
}

pub fn wakes_across() -> Result<(), String> {
    let data = Data::new(0)?;
    let (shm, mem) = (object("sem", 1)?, memfd("sem"));
    check!(ftruncate(mem, PAGE_SIZE) == 0, "ftruncate");
    for (what, fd) in [("an object", shm), ("a memfd", mem)] {
        let (one, two, own) = (Space::new()?, Space::new()?, Space::new()?);
        map(&one, BASE, MAP_SHARED, fd)?;
        map(&two, ELSEWHERE, MAP_SHARED, fd)?;
        map(&own, BASE, MAP_PRIVATE, fd)?;
        let cases = [
            ("the same word", &two, ELSEWHERE + 8, 0, 1),
            ("its neighbour", &two, ELSEWHERE + 12, 0, 0),
            ("a private wake", &two, ELSEWHERE + 8, PRIVATE, 0),
            ("a private copy", &own, BASE + 8, 0, 0),
        ];
        for (who, space, at, flags, want) in cases {
            let got = reaches(&one, space, at, flags)?;
            check!(got == want, "{what}: {who} woke {got}");
        }
        // The first store makes the page writable, in the same frame.
        two.store(ELSEWHERE + 8, b"post")?;
        let got = reaches(&one, &two, ELSEWHERE + 8, 0)?;
        check!(got == 1, "{what}: after a store, woke {got}");
    }
    // Nobody shares anonymous private memory, whatever the call says.
    let (one, two) = (Space::new()?, Space::new()?);
    for space in [&one, &two] {
        map(space, BASE, MAP_PRIVATE | MAP_ANONYMOUS, u64::MAX)?;
    }
    check!(reaches(&one, &two, BASE + 8, 0)? == 0, "private memory");
    check!(reaches(&one, &one, BASE + 8, PRIVATE)? == 1, "its own");
    drop((one, two));
    close(shm);
    close(mem);
    check!(shm_unlink("sem") == 0, "shm_unlink");
    data.check_clean()
}

/// Waiters move between words of shared memory and are woken there.
pub fn requeue_across() -> Result<(), String> {
    let data = Data::new(0)?;
    let fd = object("cond", 1)?;
    let (one, two) = (Space::new()?, Space::new()?);
    map(&one, BASE, MAP_SHARED, fd)?;
    map(&two, ELSEWHERE, MAP_SHARED, fd)?;
    let slots = [sleeper()?, sleeper()?, sleeper()?];
    one.enter();
    for slot in slots {
        hooks::park_shared(slot, BASE);
    }
    two.enter();
    let moved = sys6(FUTEX, [ELSEWHERE, CMP_REQUEUE, 1, ALL, ELSEWHERE + 64, 0]);
    check!(moved == 3, "requeue returned {moved}");
    check!(wake(ELSEWHERE, 0) == 0, "one stayed");
    one.enter();
    check!(wake(BASE + 64, 0) == 2, "the moved ones were not found");
    check!(hooks::total() == 0, "waiters leaked");
    task::harness::reset();
    drop((one, two));
    close(fd);
    check!(shm_unlink("cond") == 0, "shm_unlink");
    data.check_clean()
}

/// A process-shared call looks at the page to say whose word it is.
pub fn bad_address() -> Result<(), String> {
    let data = Data::new(0)?;
    let space = Space::new()?;
    space.enter();
    let trusted = crate::user_ptr::set_trust_kernel_pointers(false);
    let (shared, private) = (wake(BASE, 0), wake(BASE, PRIVATE));
    crate::user_ptr::set_trust_kernel_pointers(trusted);
    check!(errno(shared) == EFAULT, "shared gave {shared:#x}");
    check!(private == 0, "private gave {private:#x}");
    drop(space);
    data.check_clean()
}

/// Objects come and go under waiters of changing processes: a frame that is
/// used again never has an old waiter.
pub fn soak() -> Result<(), String> {
    let data = Data::new(0)?;
    for round in 0..400u64 {
        let fd = object("s", 1)?;
        let (one, two) = (Space::new()?, Space::new()?);
        map(&one, BASE, MAP_SHARED, fd)?;
        map(&two, ELSEWHERE, MAP_SHARED, fd)?;
        let word = (round % 1024) * 4;
        check!(wake(ELSEWHERE + word, 0) == 0, "round {round}: a stranger");
        let slots = [sleeper()?, sleeper()?];
        one.enter();
        for slot in slots {
            hooks::park_shared(slot, BASE + word);
        }
        two.enter();
        check!(wake(ELSEWHERE + word, 0) == 2, "round {round}");
        check!(hooks::total() == 0, "round {round}: waiters leaked");
        task::harness::reset();
        drop((one, two));
        close(fd);
        check!(shm_unlink("s") == 0, "shm_unlink");
    }
    data.check_clean()
}
