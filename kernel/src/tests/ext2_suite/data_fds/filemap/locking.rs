//! `mlock` and its relatives, `mincore` and `os.lazy.memory.v1`
//! (`mem::locking`): what comes in and when, what may not be locked, what
//! follows a mapping as it is cut, moved and grown, and a soak against a model.

mod later;

use super::*;
use crate::mem::vma::{self, Keep};
use crate::tests::linux_suite::mmap_quota::{used, with_quota, MIB};
use crate::tests::vfs_client::{code, with_services, Direct};
use messenger_generated::os_lazy_memory_v1 as wire;

pub(in crate::tests) const CASES: &[(&str, Test)] = &[
    ("linux_mlock_brings_pages_in", brings_pages_in),
    ("linux_mlock_refusals", refusals),
    ("linux_mlock_follows_the_mapping", follows_the_mapping),
    ("linux_mlockall", lock_all),
    ("linux_mlock_of_files", files),
    ("linux_mincore_arguments", mincore_arguments),
    ("linux_mlock_quota", quota),
    ("linux_memory_service", service),
    ("linux_mlock_of_memory_opened_later", later::opened),
    ("linux_mlock_leaves_unlocked_growth", later::unlocked_grows),
    ("linux_mlock_native_heap", later::native_heap),
    ("linux_mlock_text_made_writable", later::text_made_writable),
    ("linux_mlock_leaves_memory_free", later::leaves_some),
    ("linux_mlock_needs_no_memory", later::needs_none),
    ("linux_mlock_many_ranges", later::many_ranges),
    ("linux_mlock_changed_meanwhile", later::changed_meanwhile),
    ("linux_mlock_read_meanwhile", later::read_meanwhile),
    ("linux_mlockall_without_memory", later::all_without_memory),
    ("linux_mlockall_past_the_quota", later::all_past_the_quota),
    (
        "linux_mlock_copy_without_quota",
        later::a_copy_without_quota,
    ),
    ("linux_mincore_tells_owners", later::whom_mincore_tells),
    ("linux_mlock_soak", soak),
];

const MS_INVALIDATE: u64 = 2;
const SYS_BRK: u64 = 12;
const SYS_MINCORE: u64 = 27;
const SYS_MADVISE: u64 = 28;
const SYS_MLOCK: u64 = 149;
const SYS_MUNLOCK: u64 = 150;
const SYS_MLOCKALL: u64 = 151;
const SYS_MUNLOCKALL: u64 = 152;
const SYS_MLOCK2: u64 = 325;

const ANON: u64 = 0x20;
const LOCKED: u64 = 0x2000;
const NORESERVE: u64 = 0x4000;
const DONTNEED: u64 = 4;
const ON_FAULT: u64 = 1;
const CURRENT: u64 = 1;
const FUTURE: u64 = 2;
const ALL_ON_FAULT: u64 = 4;

const NOMEM: u64 = errno(12);
const INVALID: u64 = errno(22);

const fn errno(number: i64) -> u64 {
    (-number) as u64
}

fn mlock(addr: u64, len: u64) -> u64 {
    syscall(SYS_MLOCK, addr, len, 0, 0)
}

fn munlock(addr: u64, len: u64) -> u64 {
    syscall(SYS_MUNLOCK, addr, len, 0, 0)
}

/// `count` pages of new memory at `addr`.
fn memory(addr: u64, count: u64, prot: u64) -> Result<(), String> {
    let got = mmap(
        addr,
        count * PAGE_SIZE,
        prot,
        MAP_PRIVATE | MAP_FIXED | ANON,
        u64::MAX,
        0,
    );
    check!(got == addr, "mmap at {addr:#x} gave {got:#x}");
    Ok(())
}

/// A letter for each of `count` pages from `addr`: `x` in memory, `.` not.
fn map_of(addr: u64, count: u64) -> Result<String, String> {
    let mut seen = vec![7u8; count as usize];
    let vec = seen.as_mut_ptr() as u64;
    let got = syscall(SYS_MINCORE, addr, count * PAGE_SIZE, vec, 0);
    check!(got == 0, "mincore gave {got:#x}");
    let letters = seen.iter().map(|byte| match byte {
        0 => '.',
        1 => 'x',
        _ => '?',
    });
    Ok(letters.collect())
}

fn expect(addr: u64, want: &str) -> Result<(), String> {
    let got = map_of(addr, want.len() as u64)?;
    check!(got == want, "{got}, not {want}");
    Ok(())
}

fn locked_pages() -> u64 {
    vma::locked_bytes(mem::active_space()) / PAGE_SIZE
}

/// What is locked comes in, rounded out to whole pages, and only that; what
/// was there stays as it was; `madvise` may not drop it until it is unlocked.
fn brings_pages_in() -> Result<(), String> {
    let space = Space::new()?;
    space.enter();
    memory(BASE, 8, RW)?;
    expect(BASE, "........")?;
    space.store(BASE + PAGE_SIZE, b"kept")?;
    check!(mlock(BASE + 100, PAGE_SIZE) == 0, "mlock");
    expect(BASE, "xx......")?;
    check!(locked_pages() == 2, "{} locked", locked_pages());
    check!(space.load(BASE + PAGE_SIZE, 4)? == b"kept", "contents");
    let entry = space.entry(BASE).ok_or("no page")?;
    check!(entry.prot.write, "a store would fault");
    // Marked only.
    let last = BASE + 6 * PAGE_SIZE;
    check!(syscall(SYS_MLOCK2, last, 1, ON_FAULT, 0) == 0, "mlock2");
    expect(BASE, "xx......")?;
    check!(locked_pages() == 3, "{} locked", locked_pages());
    let drop = |addr| syscall(SYS_MADVISE, addr, PAGE_SIZE, DONTNEED, 0);
    check!(drop(BASE) == INVALID, "dropped a locked page");
    check!(munlock(BASE, PAGE_SIZE) == 0, "munlock");
    expect(BASE, "xx......")?;
    check!(drop(BASE) == 0, "madvise");
    expect(BASE, ".x......")?;
    check!(mlock(BASE, 0) == 0 && munlock(BASE, 0) == 0, "no bytes");
    // A page shared with a child since a fork is a store's to copy; not after.
    space.store(BASE + 3 * PAGE_SIZE, b"mine")?;
    let table = mem::clone_user_table(space.table).ok_or("fork")?;
    let child = space.child(table);
    check!(vma::locked_bytes(table) == 0, "the child's are locked");
    check!(mlock(BASE + 3 * PAGE_SIZE, 1) == 0, "after a fork");
    let entry = space.entry(BASE + 3 * PAGE_SIZE).ok_or("no page")?;
    check!(entry.prot.write, "a store would still copy");
    check!(space.load(BASE + 3 * PAGE_SIZE, 4)? == b"mine", "contents");
    check!(
        child.load(BASE + 3 * PAGE_SIZE, 4)? == b"mine",
        "the child's"
    );
    Ok(())
}

/// A hole, memory that may not be touched, and numbers that are no range.
fn refusals() -> Result<(), String> {
    let space = Space::new()?;
    space.enter();
    memory(BASE, 2, RW)?;
    memory(BASE + 3 * PAGE_SIZE, 2, RW)?;
    for call in [SYS_MLOCK, SYS_MUNLOCK] {
        let go = |addr, len| syscall(call, addr, len, 0, 0);
        check!(go(BASE, 5 * PAGE_SIZE) == NOMEM, "{call}: a hole");
        check!(go(BASE + 2 * PAGE_SIZE, 1) == NOMEM, "{call}: nothing");
        check!(go(BASE, u64::MAX) == INVALID, "{call}: around the end");
        check!(
            go(mem::USER_TOP - PAGE_SIZE, 1 << 20) == NOMEM,
            "{call}: top"
        );
        check!(go(1 << 63, PAGE_SIZE) == NOMEM, "{call}: the kernel's");
    }
    expect(BASE, "..")?;
    check!(locked_pages() == 0, "a refused one is locked");
    check!(syscall(SYS_MLOCK2, BASE, 1, 2, 0) == INVALID, "a flag");
    for flags in [0, ALL_ON_FAULT, 8, 1 << 32] {
        let got = syscall(SYS_MLOCKALL, flags, 0, 0, 0);
        check!(got == INVALID, "mlockall({flags}) gave {got:#x}");
    }
    memory(BASE + 8 * PAGE_SIZE, 1, PROT_NONE)?;
    check!(mlock(BASE + 8 * PAGE_SIZE, 1) == NOMEM, "PROT_NONE");
    Ok(())
}

/// A cut leaves each side as it was; what is moved and what it grows by are
/// locked; what is mapped over it is not.
fn follows_the_mapping() -> Result<(), String> {
    let space = Space::new()?;
    space.enter();
    memory(BASE, 6, RW)?;
    check!(mlock(BASE, 6 * PAGE_SIZE) == 0, "mlock");
    check!(munmap(BASE + 2 * PAGE_SIZE, PAGE_SIZE) == 0, "munmap");
    check!(locked_pages() == 5, "{} after a cut", locked_pages());
    check!(mprotect(BASE, PAGE_SIZE, PROT_READ) == 0, "mprotect");
    check!(locked_pages() == 5, "{} after mprotect", locked_pages());
    memory(BASE, 1, RW)?;
    check!(locked_pages() == 4, "{} after a new one", locked_pages());
    let (from, to) = (BASE + 3 * PAGE_SIZE, BASE + 0x10_0000);
    let moved = sys6(
        SYS_MREMAP,
        [
            from,
            3 * PAGE_SIZE,
            5 * PAGE_SIZE,
            MREMAP_MAYMOVE | MREMAP_FIXED,
            to,
            0,
        ],
    );
    check!(moved == to, "mremap gave {moved:#x}");
    expect(to, "xxxxx")?;
    check!(locked_pages() == 6, "{} after a move", locked_pages());
    let grown = sys6(SYS_MREMAP, [to, 5 * PAGE_SIZE, 7 * PAGE_SIZE, 0, 0, 0]);
    check!(grown == to, "mremap gave {grown:#x}");
    expect(to, "xxxxxxx")?;
    check!(munlock(to, 7 * PAGE_SIZE) == 0, "munlock");
    check!(locked_pages() == 1, "{} at the end", locked_pages());
    // One that is to come as it is used grows by what does, too.
    memory(BASE + 0x20_0000, 1, RW)?;
    let far = BASE + 0x20_0000;
    check!(syscall(SYS_MLOCK2, far, 1, ON_FAULT, 0) == 0, "mlock2");
    let grown = sys6(SYS_MREMAP, [far, PAGE_SIZE, 3 * PAGE_SIZE, 0, 0, 0]);
    check!(grown == far, "mremap gave {grown:#x}");
    expect(far, "...")?;
    check!(locked_pages() == 4, "{} after growing", locked_pages());
    Ok(())
}

/// `mlockall`: what there is, what comes, and both; `MAP_LOCKED`.
fn lock_all() -> Result<(), String> {
    let space = Space::new()?;
    space.enter();
    let all = |flags| syscall(SYS_MLOCKALL, flags, 0, 0, 0);
    memory(BASE, 2, RW)?;
    // What may not be touched is passed over.
    memory(BASE + 4 * PAGE_SIZE, 2, PROT_NONE)?;
    check!(all(CURRENT) == 0, "what there is");
    expect(BASE, "xx")?;
    let later = BASE + 0x10_0000;
    memory(later, 2, RW)?;
    expect(later, "..")?;
    check!(all(FUTURE) == 0, "what comes");
    expect(later, "..")?;
    memory(later + 2 * PAGE_SIZE, 2, RW)?;
    expect(later, "..xx")?;
    let heap = syscall(SYS_BRK, 0, 0, 0, 0);
    let more = heap + 2 * PAGE_SIZE;
    check!(syscall(SYS_BRK, more, 0, 0, 0) == more, "brk");
    expect(heap.next_multiple_of(PAGE_SIZE), "xx")?;
    check!(munmap(heap, 2 * PAGE_SIZE) == 0, "munmap");
    check!(
        all(CURRENT | FUTURE | ALL_ON_FAULT) == 0,
        "as they are used"
    );
    memory(later + 4 * PAGE_SIZE, 1, RW)?;
    expect(later, "..xx.")?;
    check!(locked_pages() == 9, "{} locked", locked_pages());
    // Without `MCL_FUTURE` that ends.
    check!(all(CURRENT) == 0, "what there is");
    expect(later, "xxxxx")?;
    memory(later + 5 * PAGE_SIZE, 1, RW)?;
    expect(later, "xxxxx.")?;
    check!(all(FUTURE) == 0, "what comes");
    check!(syscall(SYS_MUNLOCKALL, 0, 0, 0, 0) == 0, "munlockall");
    check!(locked_pages() == 0, "{} locked", locked_pages());
    memory(later + 6 * PAGE_SIZE, 1, RW)?;
    expect(later, "xxxxx..")?;
    let flags = MAP_PRIVATE | MAP_FIXED | ANON | LOCKED;
    let own = later + 8 * PAGE_SIZE;
    check!(
        mmap(own, 2 * PAGE_SIZE, RW, flags, u64::MAX, 0) == own,
        "mmap"
    );
    expect(own, "xx")?;
    check!(locked_pages() == 2, "{} locked", locked_pages());
    Ok(())
}

/// A file's pages: read in by a lock, in memory for whoever maps the file, and
/// beyond its end there are none.
fn files() -> Result<(), String> {
    on_both(|dir| {
        let path = format!("{dir}/locked");
        put(&path, &pattern(3 * PAGE_SIZE as usize, 3))?;
        let space = Space::new()?;
        space.enter();
        let fd = open_rw(&path)?;
        let (one, other) = (BASE, BASE + 0x10_0000);
        for (at, kind) in [(one, MAP_SHARED), (other, MAP_PRIVATE)] {
            let got = mmap(at, 4 * PAGE_SIZE, RW, kind | MAP_FIXED, fd, 0);
            check!(got == at, "mmap gave {got:#x}");
        }
        expect(one, "....")?;
        check!(mlock(one, 2 * PAGE_SIZE) == 0, "shared");
        expect(one, "xx..")?;
        expect(other, "xx..")?;
        check!(mlock(other, 3 * PAGE_SIZE) == 0, "private");
        let entry = space.entry(other).ok_or("no page")?;
        check!(entry.prot.write, "a store would copy");
        check!(space.load(other, 64)? == pattern(64, 3), "contents");
        let drop_cached = || msync(one, PAGE_SIZE, MS_SYNC | MS_INVALIDATE);
        check!(drop_cached() == errno(16), "invalidated locked memory");
        check!(msync(one, PAGE_SIZE, MS_SYNC) == 0, "msync");
        check!(munlock(one, 2 * PAGE_SIZE) == 0, "munlock");
        check!(drop_cached() == 0, "msync after munlock");
        check!(mlock(one, 4 * PAGE_SIZE) == NOMEM, "past the end");
        check!(munmap(one, 4 * PAGE_SIZE) == 0, "munmap");
        check!(munmap(other, 4 * PAGE_SIZE) == 0, "munmap");
        check!(locked_pages() == 0, "{} locked", locked_pages());
        close(fd);
        Ok(())
    })
}

fn mincore_arguments() -> Result<(), String> {
    let space = Space::new()?;
    space.enter();
    memory(BASE, 600, RW)?;
    space.store(BASE + 599 * PAGE_SIZE, b"x")?;
    let mut want = ".".repeat(599);
    want.push('x');
    expect(BASE, &want)?;
    let mut one = [9u8; 2];
    let vec = one.as_mut_ptr() as u64;
    let go = |addr, len, vec| syscall(SYS_MINCORE, addr, len, vec, 0);
    check!(go(BASE, 1, vec) == 0 && one == [0, 9], "{one:?}");
    check!(go(BASE, 0, vec) == 0, "nothing");
    check!(go(BASE + 1, PAGE_SIZE, vec) == INVALID, "not a page");
    check!(
        go(BASE + 599 * PAGE_SIZE, 2 * PAGE_SIZE, vec) == NOMEM,
        "past it"
    );
    check!(go(BASE, u64::MAX, vec) == NOMEM, "around the end");
    let trusted = crate::user_ptr::set_trust_kernel_pointers(false);
    let nowhere = [go(BASE, PAGE_SIZE, 8), go(BASE, 300 * PAGE_SIZE, 8)];
    let wraps = go(BASE, PAGE_SIZE, u64::MAX);
    crate::user_ptr::set_trust_kernel_pointers(trusted);
    check!(nowhere == [errno(14); 2], "{nowhere:x?}");
    check!(wraps == errno(14), "{wraps:#x}");
    Ok(())
}

/// Locking a reservation is charged like touching it, stops at the quota with
/// what was brought in still there, and gives everything back.
fn quota() -> Result<(), String> {
    // In the task's own address space: that is what a charge is kept by.
    with_quota(4 * MIB, || {
        let len = 64 * MIB;
        let flags = MAP_PRIVATE | MAP_FIXED | ANON | NORESERVE;
        check!(mmap(BASE, len, RW, flags, u64::MAX, 0) == BASE, "mmap");
        check!(used() == 0, "{} for a reservation", used());
        check!(mlock(BASE, MIB) == 0, "one MiB");
        check!((MIB..MIB + 8 * PAGE_SIZE).contains(&used()), "{}", used());
        let got = mlock(BASE, len);
        check!(got == errno(11), "past the quota gave {got:#x}");
        check!((3 * MIB..=4 * MIB).contains(&used()), "{} used", used());
        check!(munmap(BASE, len) == 0, "munmap");
        check!(used() < 64 * PAGE_SIZE, "{} not given back", used());
        Ok(())
    })
}

fn said(error: wire::ClientError) -> String {
    format!("{error:?}")
}

/// The same through Messenger.
fn service() -> Result<(), String> {
    let space = Space::new()?;
    space.enter();
    memory(BASE, 4, RW)?;
    with_services(|_| {
        let client = wire::Client::try_connect(Direct).map_err(said)?;
        client.lock(BASE, 2 * PAGE_SIZE, false).map_err(said)?;
        expect(BASE, "xx..")?;
        let two = client.locked().map_err(said)?;
        check!(two == 2 * PAGE_SIZE, "{two} locked");
        let there = client.resident(BASE, 4 * PAGE_SIZE).map_err(said)?;
        check!(there == 2, "{there} in memory");
        client.unlock(BASE, PAGE_SIZE).map_err(said)?;
        check!(locked_pages() == 1, "{} locked", locked_pages());
        client.lock(BASE, 4 * PAGE_SIZE, true).map_err(said)?;
        expect(BASE, "xx..")?;
        client.lock_all(wire::SCOPE_COMING, false).map_err(said)?;
        memory(BASE + 8 * PAGE_SIZE, 1, RW)?;
        expect(BASE + 8 * PAGE_SIZE, "x")?;
        client.lock_all(wire::SCOPE_PRESENT, false).map_err(said)?;
        expect(BASE, "xxxx")?;
        memory(BASE + 9 * PAGE_SIZE, 1, RW)?;
        expect(BASE + 9 * PAGE_SIZE, ".")?;
        client.unlock_all().map_err(said)?;
        check!(locked_pages() == 0, "{} locked", locked_pages());
        for (what, got, want) in [
            ("a hole", code(client.lock(BASE, 1 << 20, false)), 12),
            ("a hole", code(client.unlock(BASE, 1 << 20)), 12),
            ("a hole", code(client.resident(BASE, 1 << 20)), 12),
            ("no range", code(client.lock(BASE, u64::MAX, false)), 22),
            ("too much", code(client.resident(BASE, (1 << 30) + 1)), 22),
            ("no scope", code(client.lock_all(3, false)), 22),
        ] {
            check!(got == want, "{what} gave {got}, not {want}");
        }
        Ok(())
    })
}

/// Random locks, unlocks, maps and unmaps of a few pages against a model of
/// each page.
fn soak() -> Result<(), String> {
    const PAGES: usize = 24;
    let space = Space::new()?;
    space.enter();
    let mut seed = 0x10c6_ed00_0000_0001u64;
    let mut next = |below: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 24) % below
    };
    // Mapped (and in memory), and how it is kept.
    let mut model = [(None::<bool>, Keep::Plain); PAGES];
    for round in 0..20_000u32 {
        let first = next(PAGES as u64) as usize;
        let count = 1 + next((PAGES - first) as u64) as usize;
        let (addr, len) = (BASE + first as u64 * PAGE_SIZE, count as u64 * PAGE_SIZE);
        let range = &mut model[first..first + count];
        let whole = range.iter().all(|page| page.0.is_some());
        let want = if whole { 0 } else { NOMEM };
        let (got, want) = match next(6) {
            0 => {
                range.fill((Some(false), Keep::Plain));
                memory(addr, count as u64, RW)?;
                (0, 0)
            }
            1 => {
                range.fill((None, Keep::Plain));
                (munmap(addr, len), 0)
            }
            2 => {
                if whole {
                    range.fill((Some(true), Keep::Present));
                }
                (mlock(addr, len), want)
            }
            3 => {
                if whole {
                    range.iter_mut().for_each(|page| page.1 = Keep::OnFault);
                }
                (syscall(SYS_MLOCK2, addr, len, ON_FAULT, 0), want)
            }
            4 => {
                if whole {
                    range.iter_mut().for_each(|page| page.1 = Keep::Plain);
                }
                (munlock(addr, len), want)
            }
            _ => {
                let plain = whole && range.iter().all(|page| page.1 == Keep::Plain);
                if !plain {
                    continue;
                }
                range.fill((Some(false), Keep::Plain));
                (syscall(SYS_MADVISE, addr, len, DONTNEED, 0), 0)
            }
        };
        check!(got == want, "round {round}: {got:#x}, not {want:#x}");
        let locked = model.iter().filter(|page| page.1 != Keep::Plain).count() as u64;
        check!(
            locked_pages() == locked,
            "round {round}: {}",
            locked_pages()
        );
        for (index, (there, _)) in model.iter().enumerate() {
            let entry = space.entry(BASE + index as u64 * PAGE_SIZE);
            check!(
                entry.is_some() == (*there == Some(true)),
                "round {round}: page {index} is {entry:?}, not {there:?}"
            );
        }
    }
    Ok(())
}
