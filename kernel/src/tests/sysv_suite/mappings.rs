//! Segments in address spaces: where they go, what may be done to them there,
//! and how an address space lets go of them.

use super::segments::{attach, detach, get, remove, users};
use super::*;

const RDONLY: u64 = 0o10000;
const RND: u64 = 0o20000;
const REMAP: u64 = 0o40000;
const EXEC: u64 = 0o100000;

const MPROTECT: u64 = 10;
const MUNMAP: u64 = 11;
const MREMAP: u64 = 25;
const READ_WRITE: u64 = 3;

const BASE: u64 = 0x5000_0000;

/// Run `body` in an address space of its own with a new segment of `pages`.
fn with_segment(
    pages: u64,
    body: impl FnOnce(&Space, u64) -> Result<(), String>,
) -> Result<(), String> {
    world(|| {
        let id = get(9, pages * PAGE, CREAT | 0o700).map_err(errno)?;
        let space = Space::new()?;
        space.enter();
        body(&space, id)
    })
}

pub fn addresses() -> Result<(), String> {
    with_segment(2, |space, id| {
        expect(&[
            ("between pages", attach(id, BASE + 1, 0), Err(EINVAL)),
            ("rounded", attach(id, BASE + 1, RND), Ok(BASE)),
            ("taken", attach(id, BASE, 0), Err(EINVAL)),
            ("half taken", attach(id, BASE - PAGE, 0), Err(EINVAL)),
            (
                "beside it",
                attach(id, BASE + 2 * PAGE, 0),
                Ok(BASE + 2 * PAGE),
            ),
            ("over nowhere", attach(id, 0, REMAP), Err(EINVAL)),
            ("the null page", attach(id, 1, RND), Err(EINVAL)),
            (
                "over the null page",
                attach(id, 1, RND | REMAP),
                Err(EINVAL),
            ),
            ("the kernel's", attach(id, 1 << 47, 0), Err(EINVAL)),
            (
                "the last page",
                attach(id, u64::MAX & !4095, 0),
                Err(EINVAL),
            ),
            ("four users", users(id), Ok(2)),
        ])?;
        // Over another: the one that was there is gone.
        let other = get(0, 2 * PAGE, 0o600).map_err(errno)?;
        space.store(BASE, b"old")?;
        check!(attach(other, BASE, REMAP) == Ok(BASE), "over it");
        check!(users(id) == Ok(1) && users(other) == Ok(1), "the users");
        check!(space.load(BASE, 3)? == [0; 3], "the old bytes");
        check!(detach(BASE + PAGE) == Err(EINVAL), "not where it begins");
        check!(detach(BASE) == Ok(0) && users(other) == Ok(0), "detach");
        check!(space.load(BASE + 2 * PAGE, 3)? == b"old", "the other one");
        Ok(())
    })
}

/// An address space has so many, whatever they are, and the rest of it goes on.
pub fn many() -> Result<(), String> {
    const MOST: usize = 256;
    with_segment(1, |_, id| {
        for at in 0..MOST {
            check!(attach(id, 0, 0).is_ok(), "number {at}");
        }
        check!(attach(id, 0, 0) == Err(ENOMEM), "one more");
        check!(users(id) == Ok(MOST as u64), "{:?} users", users(id));
        let first = crate::mem::vma::list(crate::mem::active_space());
        let first = first.first().ok_or("nothing is mapped")?.start;
        check!(detach(first) == Ok(0), "detach");
        check!(attach(id, first, 0) == Ok(first), "in its place");
        Ok(())
    })
}

/// Attached to read, it cannot be written to, nor be made so.
pub fn read_only() -> Result<(), String> {
    with_segment(1, |space, id| {
        check!(attach(id, BASE, RDONLY) == Ok(BASE), "attach");
        check!(space.can_touch(BASE, false), "a load");
        check!(!space.can_touch(BASE, true), "a store");
        let protect = |prot| sys(MPROTECT, &[BASE, PAGE, prot]);
        check!(protect(READ_WRITE) == Err(EACCES), "made writable");
        check!(protect(1) == Ok(0), "left readable");
        check!(detach(BASE) == Ok(0), "detach");
        // One that may be written to may be protected and opened again.
        check!(attach(id, BASE, 0) == Ok(BASE), "attach to write");
        space.store(BASE, b"x")?;
        check!(
            protect(1) == Ok(0) && !space.can_touch(BASE, true),
            "protect"
        );
        check!(protect(READ_WRITE) == Ok(0), "open again");
        check!(space.can_touch(BASE, true), "a store again");
        check!(detach(BASE) == Ok(0), "detach");
        check!(attach(id, BASE, EXEC | RDONLY) == Ok(BASE), "to run");
        let leaf = space.can_touch(BASE, false);
        check!(leaf, "a load of code");
        Ok(())
    })
}

/// A child has the segment too: the same bytes, and one more user.
pub fn fork() -> Result<(), String> {
    with_segment(2, |parent, id| {
        check!(attach(id, BASE, 0) == Ok(BASE), "attach");
        parent.store(BASE, b"before")?;
        let table = mem::clone_user_table(parent.table()).ok_or("fork")?;
        let child = parent.child(table);
        check!(users(id) == Ok(2), "{:?} users", users(id));
        parent.store(BASE + 8, b"parent")?;
        child.store(BASE + PAGE, b"child")?;
        check!(child.load(BASE, 6)? == b"before", "what was there");
        check!(child.load(BASE + 8, 6)? == b"parent", "a later store");
        check!(parent.load(BASE + PAGE, 5)? == b"child", "the child's");
        child.enter();
        check!(
            detach(BASE) == Ok(0) && users(id) == Ok(1),
            "the child's own"
        );
        check!(attach(id, BASE, 0) == Ok(BASE), "again");
        drop(child);
        check!(users(id) == Ok(1), "the child ended: {:?}", users(id));
        check!(parent.load(BASE + PAGE, 5)? == b"child", "still there");
        Ok(())
    })
}

/// A hole in the middle, and a piece that moved: `shmdt` finds what is where
/// it was put.
pub fn pieces() -> Result<(), String> {
    with_segment(4, |space, id| {
        check!(attach(id, BASE, 0) == Ok(BASE), "attach");
        space.store(BASE + 3 * PAGE, b"last")?;
        check!(sys(MUNMAP, &[BASE + PAGE, PAGE]) == Ok(0), "munmap");
        check!(!space.can_touch(BASE + PAGE, false), "the hole");
        check!(space.load(BASE + 3 * PAGE, 4)? == b"last", "behind it");
        check!(detach(BASE) == Ok(0), "detach");
        check!(!space.can_touch(BASE + 3 * PAGE, false), "a piece is left");
        check!(users(id) == Ok(0), "{:?} users", users(id));

        check!(attach(id, BASE, 0) == Ok(BASE), "attach again");
        let (may_move, fixed) = (1, 2);
        let to = BASE + 64 * PAGE;
        let size = 4 * PAGE;
        let moved = sys(MREMAP, &[BASE, size, size, may_move | fixed, to]);
        check!(moved == Ok(to), "mremap gave {moved:?}");
        check!(space.load(to + 3 * PAGE, 4)? == b"last", "the moved bytes");
        check!(users(id) == Ok(1), "{:?} users after", users(id));
        check!(detach(BASE) == Err(EINVAL), "where it was");
        check!(detach(to) == Ok(0) && users(id) == Ok(0), "where it is");
        Ok(())
    })
}

/// However many parts of a segment go wherever: it is attached once.
pub fn scattered() -> Result<(), String> {
    const PAGES: u64 = 300;
    with_segment(PAGES, |space, id| {
        check!(attach(id, BASE, 0) == Ok(BASE), "attach");
        let (may_move, fixed) = (1, 2);
        let place = |page: u64| BASE + (PAGES + 2 * page) * PAGE;
        for page in 0..PAGES {
            let from = BASE + page * PAGE;
            space.store(from, &page.to_le_bytes())?;
            let args = [from, PAGE, PAGE, may_move | fixed, place(page)];
            check!(sys(MREMAP, &args) == Ok(place(page)), "move {page}");
        }
        check!(users(id) == Ok(1), "{:?} users", users(id));
        let held = crate::mem::vma::segments_attached(space.table());
        check!(held == 1, "the address space has it {held} times");
        for page in 0..PAGES {
            let bytes = space.load(place(page), 8)?;
            check!(bytes == page.to_le_bytes(), "page {page}: {bytes:?}");
            check!(users(id) == Ok(1), "gone before page {page}");
            // Where the whole would begin, had this part not left it.
            check!(detach(place(page) - page * PAGE) == Ok(0), "detach {page}");
        }
        check!(users(id) == Ok(0), "{:?} users at the end", users(id));
        Ok(())
    })
}

/// Removed while it is in use, a segment stays for who has it, and its key is
/// free at once.
pub fn removed_in_use() -> Result<(), String> {
    const DEST: u32 = 0o1000;
    with_segment(1, |space, id| {
        check!(attach(id, BASE, 0) == Ok(BASE), "attach");
        space.store(BASE, b"kept")?;
        check!(remove(id) == Ok(0), "remove");
        check!(get(9, 0, 0) == Err(ENOENT), "the key");
        let next = get(9, 1, CREAT | 0o600).map_err(errno)?;
        check!(next != id, "the same again");
        let (_, stat) = fill(SHMCTL, id, STAT).map_err(errno)?;
        check!(field32(&stat, 20) & DEST != 0, "not marked");
        check!(field32(&stat, 0) == 0, "its key");
        check!(attach(id, BASE + PAGE, 0).is_ok(), "the id finds it");
        check!(space.load(BASE + PAGE, 4)? == b"kept", "the bytes");
        check!(detach(BASE) == Ok(0), "detach");
        check!(users(id) == Ok(1), "{:?} users", users(id));
        check!(detach(BASE + PAGE) == Ok(0), "detach the last");
        check!(users(id) == Err(EINVAL), "it is still there");
        Ok(())
    })
}
