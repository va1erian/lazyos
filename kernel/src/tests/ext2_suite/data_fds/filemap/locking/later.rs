//! What locking does to a range that changes after it was asked for, where it
//! stops, and whom `mincore` tells about a file.

use super::super::image::{program, start, PATH, TEXT};
use super::*;
use crate::ipc::credentials::{self, Cred};
use core::sync::atomic::{AtomicUsize, Ordering};

const USER: Cred = Cred::new(1000, 1000, 0, 0, 0);
const SYS_SBRK: u64 = 4;

fn lock_all(flags: u64) -> Result<(), String> {
    let got = syscall(SYS_MLOCKALL, flags, 0, 0, 0);
    check!(got == 0, "mlockall({flags}) gave {got:#x}");
    Ok(())
}

/// Memory that could not be touched comes in when it may be, as the stack of a
/// new thread does.
pub(super) fn opened() -> Result<(), String> {
    let space = Space::new()?;
    space.enter();
    lock_all(FUTURE)?;
    memory(BASE, 3, PROT_NONE)?;
    expect(BASE, "...")?;
    check!(
        mprotect(BASE + PAGE_SIZE, 2 * PAGE_SIZE, RW) == 0,
        "mprotect"
    );
    expect(BASE, ".xx")?;
    check!(munlock(BASE, 3 * PAGE_SIZE) == 0, "munlock");
    check!(mprotect(BASE, PAGE_SIZE, RW) == 0, "mprotect");
    expect(BASE, ".xx")
}

/// What was not locked is not by growing or moving, whatever is to come.
pub(super) fn unlocked_grows() -> Result<(), String> {
    let space = Space::new()?;
    space.enter();
    memory(BASE, 2, RW)?;
    lock_all(FUTURE)?;
    let grown = sys6(SYS_MREMAP, [BASE, 2 * PAGE_SIZE, 4 * PAGE_SIZE, 0, 0, 0]);
    check!(grown == BASE, "mremap gave {grown:#x}");
    expect(BASE, "....")?;
    check!(locked_pages() == 0, "{} locked", locked_pages());
    Ok(())
}

/// A native program's heap.
pub(super) fn native_heap() -> Result<(), String> {
    let space = Space::new()?;
    space.enter();
    let old = task::heap_break();
    let heap = process::USER_HEAP_BASE;
    task::set_heap_break(heap);
    let grown = native_growth(heap);
    task::set_heap_break(old);
    grown
}

fn native_growth(heap: u64) -> Result<(), String> {
    let sbrk = |by| process::dispatch_for_test(SYS_SBRK, by, 0, 0);
    check!(sbrk(PAGE_SIZE) == heap, "sbrk");
    lock_all(FUTURE)?;
    check!(sbrk(2 * PAGE_SIZE) == heap + PAGE_SIZE, "sbrk");
    expect(heap, ".xx")?;
    check!(
        task::heap_break() == heap + 3 * PAGE_SIZE,
        "the break is {:#x}",
        task::heap_break()
    );
    check!(munmap(heap, 3 * PAGE_SIZE) == 0, "munmap");
    Ok(())
}

/// A program's text that it makes writable stays as it was, locked or not.
pub(super) fn text_made_writable() -> Result<(), String> {
    let _data = Data::new(0)?;
    put(PATH, &program(0))?;
    let space = start(PATH)?;
    space.enter();
    check!(mlock(TEXT, 2 * PAGE_SIZE) == 0, "mlock");
    lock_all(FUTURE)?;
    check!(mprotect(TEXT, 4 * PAGE_SIZE, RW) == 0, "mprotect");
    check!(locked_pages() == 2, "{} locked", locked_pages());
    let entry = space.entry(TEXT).ok_or("no page")?;
    check!(entry.prot.write, "a store would copy");
    check!(
        space.entry(TEXT + 2 * PAGE_SIZE).is_none(),
        "brought in what is not locked"
    );
    Ok(())
}

/// Locking stops while there is memory left for others; a touch does not.
pub(super) fn leaves_some() -> Result<(), String> {
    let space = Space::new()?;
    space.enter();
    memory(BASE, 4, RW)?;
    space.store(BASE, b"x")?;
    mem::locking::MORE_SPARE.store(usize::MAX, Ordering::Relaxed);
    let (there, more) = (mlock(BASE, PAGE_SIZE), mlock(BASE, 4 * PAGE_SIZE));
    let touched = space.store(BASE + 3 * PAGE_SIZE, b"x");
    mem::locking::MORE_SPARE.store(0, Ordering::Relaxed);
    touched?;
    check!(there == 0, "a page that is in gave {there:#x}");
    check!(more == errno(11), "past the limit gave {more:#x}");
    expect(BASE, "x..x")
}

/// What takes no memory is not refused for want of it: a page whose other owner
/// is gone, and one of a file that somebody has in.
pub(super) fn needs_none() -> Result<(), String> {
    on_both(|dir| {
        let path = format!("{dir}/in");
        put(&path, &pattern(PAGE_SIZE as usize, 6))?;
        let space = Space::new()?;
        space.enter();
        memory(BASE, 1, RW)?;
        space.store(BASE, b"x")?;
        let table = mem::clone_user_table(space.table).ok_or("fork")?;
        drop(space.child(table));
        space.enter();
        let fd = open_ro(&path)?;
        let (one, other) = (BASE + 0x10_0000, BASE + 0x20_0000);
        for at in [one, other] {
            let got = mmap(at, PAGE_SIZE, PROT_READ, MAP_SHARED | MAP_FIXED, fd, 0);
            check!(got == at, "mmap gave {got:#x}");
        }
        check!(mlock(one, PAGE_SIZE) == 0, "mlock");
        mem::locking::MORE_SPARE.store(usize::MAX, Ordering::Relaxed);
        let got = [BASE, other].map(|at| mlock(at, PAGE_SIZE));
        mem::locking::MORE_SPARE.store(0, Ordering::Relaxed);
        check!(got == [0, 0], "{got:x?}");
        let entry = space.entry(BASE).ok_or("no page")?;
        check!(entry.prot.write, "a store would fault");
        check!(munmap(one, PAGE_SIZE) == 0, "munmap");
        check!(munmap(other, PAGE_SIZE) == 0, "munmap");
        close(fd);
        Ok(())
    })
}

const MANY: u64 = 600;
static PAUSES: AtomicUsize = AtomicUsize::new(0);

/// Run `call` with `pause` in place of the other tasks' turns; how many.
fn paused(pause: fn(), call: impl FnOnce() -> u64) -> (u64, usize) {
    PAUSES.store(0, Ordering::Relaxed);
    *mem::locking::PAUSE.lock() = Some(pause);
    let got = call();
    *mem::locking::PAUSE.lock() = None;
    (got, PAUSES.load(Ordering::Relaxed))
}

fn count() {
    PAUSES.fetch_add(1, Ordering::Relaxed);
}

/// Other tasks have their turns also in a range of many small mappings.
pub(super) fn many_ranges() -> Result<(), String> {
    let space = Space::new()?;
    space.enter();
    memory(BASE, MANY, RW)?;
    for page in (0..MANY).step_by(2) {
        let at = BASE + page * PAGE_SIZE;
        check!(mprotect(at, PAGE_SIZE, PROT_READ) == 0, "mprotect");
    }
    let (got, turns) = paused(count, || mlock(BASE, MANY * PAGE_SIZE));
    check!((got, turns) == (0, 2), "mlock gave {got:#x}, {turns} turns");
    let mut seen = vec![0u8; MANY as usize];
    let vec = seen.as_mut_ptr() as u64;
    let look = || syscall(SYS_MINCORE, BASE, MANY * PAGE_SIZE, vec, 0);
    let (got, turns) = paused(count, look);
    check!((got, turns) == (0, 2), "mincore gave {got:#x}, {turns}");
    check!(seen.iter().all(|byte| *byte == 1), "not all are in");
    Ok(())
}

/// Another thread's work in the first turn: a page goes, one may not be touched
/// any more, and one may only be read.
fn meddle() {
    if PAUSES.fetch_add(1, Ordering::Relaxed) == 0 {
        munmap(BASE + 300 * PAGE_SIZE, PAGE_SIZE);
        mprotect(BASE + 310 * PAGE_SIZE, PAGE_SIZE, PROT_NONE);
        mprotect(BASE + 320 * PAGE_SIZE, PAGE_SIZE, PROT_READ);
    }
}

/// What other threads change while a range is brought in is left out, and
/// nothing else is.
pub(super) fn changed_meanwhile() -> Result<(), String> {
    let space = Space::new()?;
    space.enter();
    memory(BASE, MANY, RW)?;
    space.store(BASE + 320 * PAGE_SIZE, b"x")?;
    let table = mem::clone_user_table(space.table).ok_or("fork")?;
    let _child = space.child(table);
    let all = || syscall(SYS_MLOCKALL, CURRENT, 0, 0, 0);
    let (got, turns) = paused(meddle, all);
    check!(got == 0 && turns == 2, "mlockall gave {got:#x}, {turns}");
    let out: Vec<u64> = (0..MANY)
        .filter(|page| space.entry(BASE + page * PAGE_SIZE).is_none())
        .collect();
    check!(out == [300, 310], "left out: {out:?}");
    Ok(())
}

/// Another thread reads the page that is being brought in, and is first.
fn another_reads() {
    *mem::filemap::AFTER_FILE_READ.lock() = None;
    let fault = Fault {
        addr: BASE,
        user: true,
        ..Fault::default()
    };
    mem::demand_resolve(mem::active_space(), BASE, fault);
}

/// The copy for stores is made also when another thread mapped the page first.
pub(super) fn read_meanwhile() -> Result<(), String> {
    on_both(|dir| {
        let path = format!("{dir}/race");
        put(&path, &pattern(2 * PAGE_SIZE as usize, 8))?;
        let space = Space::new()?;
        space.enter();
        let fd = open_ro(&path)?;
        let got = mmap(BASE, 2 * PAGE_SIZE, RW, MAP_PRIVATE | MAP_FIXED, fd, 0);
        check!(got == BASE, "mmap gave {got:#x}");
        *mem::filemap::AFTER_FILE_READ.lock() = Some(another_reads);
        let got = mlock(BASE, 2 * PAGE_SIZE);
        *mem::filemap::AFTER_FILE_READ.lock() = None;
        check!(got == 0, "mlock gave {got:#x}");
        for page in 0..2 {
            let entry = space.entry(BASE + page * PAGE_SIZE).ok_or("no page")?;
            check!(entry.prot.write, "a store to page {page} would fault");
        }
        close(fd);
        Ok(())
    })
}

/// `mlockall` marks what it has no memory for, and says nothing.
pub(super) fn all_without_memory() -> Result<(), String> {
    let space = Space::new()?;
    space.enter();
    memory(BASE, 4, RW)?;
    mem::locking::MORE_SPARE.store(usize::MAX, Ordering::Relaxed);
    let got = lock_all(CURRENT);
    mem::locking::MORE_SPARE.store(0, Ordering::Relaxed);
    got?;
    check!(space.entry(BASE).is_none(), "it came in");
    check!(mlock(BASE, 4 * PAGE_SIZE) == 0, "mlock");
    check!(space.entry(BASE).is_some(), "it did not come in");
    Ok(())
}

/// A reservation past the quota is filled until little is left, and what lies
/// above it still comes in.
pub(super) fn all_past_the_quota() -> Result<(), String> {
    with_quota(8 * MIB, || {
        let flags = MAP_PRIVATE | MAP_FIXED | ANON | NORESERVE;
        let above = BASE + 64 * MIB;
        check!(mmap(BASE, 64 * MIB, RW, flags, u64::MAX, 0) == BASE, "mmap");
        memory(above, 4, RW)?;
        let got = lock_all(CURRENT);
        syscall(SYS_MUNLOCKALL, 0, 0, 0, 0);
        got?;
        let space = mem::active_space();
        check!(leaf_at(space, BASE).is_some(), "nothing came in");
        for page in 0..4 {
            let at = above + page * PAGE_SIZE;
            check!(leaf_at(space, at).is_some(), "page {page} above is out");
        }
        let left = (8 * MIB).saturating_sub(used());
        check!((64 * 1024..MIB).contains(&left), "{left} bytes left");
        check!(munmap(BASE, 64 * MIB) == 0, "munmap");
        check!(munmap(above, 4 * PAGE_SIZE) == 0, "munmap");
        Ok(())
    })
}

/// The copy of a page that is charged already takes no quota, so it is locked
/// also when none is left.
pub(super) fn a_copy_without_quota() -> Result<(), String> {
    with_quota(4 * MIB, || {
        let space = Space::new()?;
        space.enter();
        let flags = MAP_PRIVATE | MAP_FIXED | ANON | NORESERVE;
        check!(mmap(BASE, 8 * MIB, RW, flags, u64::MAX, 0) == BASE, "mmap");
        check!(mlock(BASE, 8 * MIB) == errno(11), "the quota held it");
        let table = mem::clone_user_table(space.table).ok_or("fork")?;
        let _child = space.child(table);
        check!(
            !space.entry(BASE).ok_or("out")?.prot.write,
            "no copy to make"
        );
        let got = mlock(BASE, PAGE_SIZE);
        check!(got == 0, "a page that is in gave {got:#x}");
        check!(space.entry(BASE).ok_or("out")?.prot.write, "not its own");
        Ok(())
    })
}

/// Which pages of a file are in is for who may write it, or owns it and is not
/// confined. Anybody else is told that all are.
pub(super) fn whom_mincore_tells() -> Result<(), String> {
    on_both(|dir| {
        let path = format!("{dir}/shared");
        put(&path, &pattern(3 * PAGE_SIZE as usize, 5))?;
        let space = Space::new()?;
        space.enter();
        let (reading, writing) = (open_ro(&path)?, open_rw(&path)?);
        let (one, other) = (BASE, BASE + 0x10_0000);
        for (at, fd) in [(one, reading), (other, writing)] {
            let got = mmap(at, 3 * PAGE_SIZE, PROT_READ, MAP_PRIVATE | MAP_FIXED, fd, 0);
            check!(got == at, "mmap gave {got:#x}");
        }
        let before = credentials::of(task::current());
        let seen = told(one, other, before);
        credentials::set(task::current(), before);
        seen?;
        check!(munmap(one, 3 * PAGE_SIZE) == 0, "munmap");
        check!(munmap(other, 3 * PAGE_SIZE) == 0, "munmap");
        close(reading);
        close(writing);
        Ok(())
    })
}

fn told(reading: u64, writing: u64, root: Cred) -> Result<(), String> {
    expect(reading, "...")?;
    credentials::set(task::current(), USER);
    expect(reading, "xxx")?;
    expect(writing, "...")?;
    with_services(|_| {
        let client = wire::Client::try_connect(Direct).map_err(said)?;
        let all = client.resident(reading, 3 * PAGE_SIZE).map_err(said)?;
        check!(all == 3, "the service told of {all}");
        Ok(())
    })?;
    credentials::set(task::current(), root);
    expect(reading, "...")
}
