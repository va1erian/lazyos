//! What another thread maps while a call that replaces a mapping waits for the
//! old one's changes to reach the disk. Its pages must not go on under the
//! rights of the new mapping.

use super::*;
use crate::fs::openfile::BEFORE_FLUSH;
use crate::mem::PAGE_SIZE;
use core::sync::atomic::{AtomicU64, Ordering};

const MAP_ANONYMOUS: u64 = 0x20;
const SOURCE: u64 = BASE + 0x20_0000;
/// Rounds of each case, for what a single one would leave behind.
const ROUNDS: usize = 20;

/// A descriptor that is open to read only, and where the other thread maps it.
static READ_ONLY: AtomicU64 = AtomicU64::new(0);
static PLACE: AtomicU64 = AtomicU64::new(0);

/// The other thread: it maps the file at [`PLACE`], and looks at it.
fn maps_it() {
    *BEFORE_FLUSH.lock() = None;
    let (at, fd) = (
        PLACE.load(Ordering::Acquire),
        READ_ONLY.load(Ordering::Acquire),
    );
    munmap(at, PAGE_SIZE);
    let got = mmap(at, PAGE_SIZE, 1, MAP_SHARED | MAP_FIXED, fd, 0);
    assert!(got == at, "the other thread's mmap gave {got:#x}");
    assert!(mem::demand_fault(mem::active_space(), at, Fault::NONE));
}

/// Run `call`, which replaces what is at `BASE`, and have the other thread map
/// its file at `place` meanwhile.
fn disturbed(space: &Space, place: u64, call: impl FnOnce() -> u64) -> Result<u64, String> {
    space.store(BASE, b"dirty")?;
    PLACE.store(place, Ordering::Release);
    *BEFORE_FLUSH.lock() = Some(maps_it);
    let got = call();
    let unused = BEFORE_FLUSH.lock().take().is_some();
    check!(!unused, "nothing was written back");
    Ok(got)
}

/// Two files with other contents, the second open to read only; `body` has the
/// first mapped to write at `BASE` and `SOURCE`, two pages each.
fn with_files(
    dir: &str,
    body: impl Fn(&Space, u64, &dyn Fn() -> Result<(), String>) -> Result<(), String>,
) -> Result<(), String> {
    let (mine, others) = (format!("{dir}/mine"), format!("{dir}/others"));
    put(&mine, &pattern(4 * PAGE_SIZE as usize, 1))?;
    let secret = pattern(PAGE_SIZE as usize, 2);
    put(&others, &secret)?;
    let held = quota::usage(0, Resource::UserMemory);
    for round in 0..ROUNDS {
        let space = Space::new()?;
        space.enter();
        let (fd, other) = (open_rw(&mine)?, open_ro(&others)?);
        READ_ONLY.store(other, Ordering::Release);
        for (at, offset) in [(BASE, 0), (SOURCE, 2 * PAGE_SIZE)] {
            let got = mmap(at, 2 * PAGE_SIZE, RW, MAP_SHARED | MAP_FIXED, fd, offset);
            check!(got == at, "mmap {got:#x}");
        }
        let unchanged = || {
            let now = pread_ok(other, PAGE_SIZE as usize, 0)?;
            check!(now == secret, "the other file was written to");
            Ok(())
        };
        body(&space, fd, &unchanged).map_err(|error| format!("round {round}: {error}"))?;
        check!(munmap(BASE, 2 * PAGE_SIZE) == 0, "munmap");
        check!(munmap(SOURCE, 2 * PAGE_SIZE) == 0, "munmap of the source");
        close(other);
        close(fd);
        drop(space);
    }
    check!(bytes_of(&others)? == secret, "the other file changed");
    let now = quota::usage(0, Resource::UserMemory);
    check!(now == held, "{now} bytes are charged, not {held}");
    Ok(())
}

/// `mmap(MAP_FIXED)`, of a file and of memory.
pub fn mapped_over() -> Result<(), String> {
    on_both(|dir| {
        with_files(dir, |space, fd, unchanged| {
            let fixed = MAP_SHARED | MAP_FIXED;
            let got = disturbed(space, BASE, || {
                mmap(BASE, PAGE_SIZE, RW, fixed, fd, PAGE_SIZE)
            })?;
            check!(got == BASE, "a file: {got:#x}");
            check!(space.entry(BASE).is_none(), "the other's page is there");
            space.store(BASE, b"to my own")?;
            unchanged()?;
            let on_file = pread_ok(fd, 9, PAGE_SIZE)?;
            check!(on_file == b"to my own", "the store went elsewhere");

            let private = MAP_PRIVATE | MAP_FIXED | MAP_ANONYMOUS;
            let got = disturbed(space, BASE, || {
                mmap(BASE, PAGE_SIZE, RW, private, u64::MAX, 0)
            })?;
            check!(got == BASE, "memory: {got:#x}");
            check!(
                space.load(BASE, 4)? == [0; 4],
                "memory with something in it"
            );
            unchanged()
        })
    })
}

/// `mremap`, whose old range and whose new one the other thread takes.
pub fn moved() -> Result<(), String> {
    on_both(|dir| {
        with_files(dir, |space, _, unchanged| {
            let how = MREMAP_MAYMOVE | MREMAP_FIXED;
            let call = || sys6(SYS_MREMAP, [SOURCE, PAGE_SIZE, PAGE_SIZE, how, BASE, 0]);
            space.store(SOURCE, b"mine")?;
            let got = disturbed(space, BASE, call)?;
            check!(got == BASE, "its new place: {got:#x}");
            check!(space.load(BASE, 4)? == b"mine", "other bytes came along");
            unchanged()?;

            // The second page of each is as it was.
            let (from, to) = (SOURCE + PAGE_SIZE, BASE);
            let got = disturbed(space, from, || {
                sys6(SYS_MREMAP, [from, PAGE_SIZE, PAGE_SIZE, how, to, 0])
            })?;
            check!(got == errno(EFAULT), "its old place: {got:#x}");
            check!(
                mem::vma::find(space.table, to).is_none(),
                "something is there"
            );
            check!(!space.can_touch(to, true), "a store to it");
            check!(!space.can_touch(from, true), "a store to the other's");
            unchanged()
        })
    })
}
