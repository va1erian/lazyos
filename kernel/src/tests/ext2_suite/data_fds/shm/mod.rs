//! POSIX shared memory (docs/architecture/shared-memory.md): the files of
//! `/dev/shm` as `shm_open` of a C library uses them, and the same objects
//! through `os.lazy.shm.v1` (`ipc::kernel_services::shm`).

use super::filemap::{ftruncate, mmap, munmap, Space, BASE, MAP_FIXED, MAP_SHARED, RW};
use super::*;
use crate::mem::PAGE_SIZE;

mod futex;
mod lifetime;
mod robust;
mod service;
mod soak;

pub(in crate::tests) const CASES: &[(&str, Test)] = &[
    ("linux_shm_two_processes", two_processes),
    ("linux_shm_survives_unlink", survives_unlink),
    ("linux_shm_listing", listing),
    ("linux_shm_links", links),
    ("linux_shm_owners", owners),
    ("linux_shm_apart_from_tmp", apart_from_tmp),
    ("linux_shm_service_methods", service::methods),
    ("linux_shm_service_mapped", service::mapped),
    ("linux_shm_service_refusals", service::refusals),
    (
        "linux_shm_service_acts_as_its_caller",
        service::acts_as_its_caller,
    ),
    ("linux_shm_service_lists_in_pages", service::lists_in_pages),
    ("linux_shm_futex_wakes_across", futex::wakes_across),
    ("linux_shm_futex_requeue", futex::requeue_across),
    ("linux_shm_futex_bad_address", futex::bad_address),
    ("linux_shm_futex_really_waits", lifetime::really_waits),
    ("linux_shm_futex_wake_op", lifetime::wake_op),
    ("linux_shm_futex_replaced_page", lifetime::replaced_page),
    ("linux_shm_futex_stale_waiter", lifetime::stale_waiter),
    ("linux_shm_robust_death", robust::death),
    ("linux_shm_robust_swept", robust::swept),
    ("linux_shm_robust_many_lists", robust::many_lists),
    ("linux_shm_robust_native_exec", robust::native_exec),
    ("linux_shm_robust_pending", robust::pending),
    ("linux_shm_robust_bad_lists", robust::bad_lists),
    ("linux_shm_futex_soak", futex::soak),
    ("linux_shm_soak", soak::objects_come_and_go),
    ("linux_shm_service_soak", soak::service_soak),
];

const O_NOFOLLOW: u64 = 0o400000;
const O_CLOEXEC: u64 = 0o2000000;
const O_NONBLOCK: u64 = 0o4000;
const SYS_GETDENTS64: u64 = 217;
const EPERM: u64 = 1;

const USER: Cred = Cred {
    uid: 1000,
    gid: 1000,
    ..Cred::ROOT
};
const OTHER: Cred = Cred {
    uid: 1001,
    gid: 1001,
    ..Cred::ROOT
};

/// `shm_open("/name", flags, mode)`, as musl and glibc make it.
fn shm_open(name: &str, flags: u64, mode: u64) -> u64 {
    let extra = O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK;
    open_mode(&at(name), flags | extra, mode)
}

/// `shm_unlink("/name")`.
fn shm_unlink(name: &str) -> u64 {
    path_call(SYS_UNLINK, &at(name), 0)
}

fn at(name: &str) -> String {
    format!("{}/{name}", fhs::mount::SHM)
}

/// A new object of `pages` pages, open for reading and writing.
fn object(name: &str, pages: u64) -> Result<u64, String> {
    let fd = shm_open(name, O_CREAT | O_EXCL | O_RDWR, 0o600);
    check!(fd < 64, "shm_open({name}) returned {fd:#x}");
    let ret = ftruncate(fd, pages * PAGE_SIZE);
    check!(ret == 0, "ftruncate returned {ret:#x}");
    Ok(fd)
}

/// Map `pages` pages of `fd` shared at [`BASE`] in `space`.
fn map_in(space: &Space, fd: u64, pages: u64) -> Result<(), String> {
    space.enter();
    let got = mmap(BASE, pages * PAGE_SIZE, RW, MAP_SHARED | MAP_FIXED, fd, 0);
    check!(got == BASE, "mmap returned {got:#x}");
    Ok(())
}

/// Two programs that open one name have the same memory; `read` agrees.
fn two_processes() -> Result<(), String> {
    let data = Data::new(0)?;
    let first = object("pair", 2)?;
    check!(fstat_size(first)? == 2 * PAGE_SIZE, "size");
    check!(
        errno(shm_open("pair", O_CREAT | O_EXCL | O_RDWR, 0o600)) == EEXIST,
        "O_EXCL made it twice"
    );
    let second = shm_open("pair", O_RDWR, 0);
    check!(second < 64, "the second open returned {second:#x}");
    let (one, two) = (Space::new()?, Space::new()?);
    map_in(&one, first, 2)?;
    map_in(&two, second, 2)?;
    check!(two.load(BASE, 4)? == [0; 4], "new bytes are not zero");
    one.store(BASE + 5, b"from one")?;
    two.store(BASE + PAGE_SIZE, b"from two")?;
    check!(two.load(BASE + 5, 8)? == b"from one", "two misses a store");
    check!(one.load(BASE + PAGE_SIZE, 8)? == b"from two", "one misses");
    check!(
        pread(second, 8, 5).as_deref() == Ok(b"from one".as_slice()),
        "read misses a store"
    );
    check!(pwrite(first, b"written!", 5) == 8, "pwrite");
    check!(
        two.load(BASE + 5, 8)? == b"written!",
        "a map misses a write"
    );
    for space in [&one, &two] {
        space.enter();
        check!(munmap(BASE, 2 * PAGE_SIZE) == 0, "munmap");
    }
    drop((one, two));
    check!(close(first) == 0 && close(second) == 0, "close");
    // The bytes are the object's: they outlive every program that had it open.
    check!(slurp(&at("pair"))?[5..13] == *b"written!", "lost at close");
    check!(shm_unlink("pair") == 0, "shm_unlink");
    check!(errno(shm_unlink("pair")) == ENOENT, "removed twice");
    data.check_clean()
}

/// `shm_unlink` takes the name; who has the object keeps it, and the name may
/// be used for a new one meanwhile.
fn survives_unlink() -> Result<(), String> {
    let data = Data::new(0)?;
    let old = object("name", 1)?;
    let space = Space::new()?;
    map_in(&space, old, 1)?;
    space.store(BASE, b"old")?;
    check!(shm_unlink("name") == 0, "shm_unlink");
    check!(errno(shm_open("name", O_RDWR, 0)) == ENOENT, "still there");
    let new = object("name", 1)?;
    check!(
        pread(new, 3, 0).as_deref() == Ok([0u8; 3].as_slice()),
        "the new object has the old one's bytes"
    );
    space.store(BASE + 3, b"er")?;
    check!(
        pread(old, 5, 0).as_deref() == Ok(b"older".as_slice()),
        "the old object is gone"
    );
    check!(munmap(BASE, PAGE_SIZE) == 0, "munmap");
    drop(space);
    check!(close(old) == 0 && close(new) == 0, "close");
    check!(shm_unlink("name") == 0, "shm_unlink of the new one");
    data.check_clean()
}

/// The names `getdents64` gives for `dir`.
fn names(dir: &str) -> Result<Vec<String>, String> {
    let fd = open(dir, O_RDONLY);
    check!(fd < 64, "open({dir}) returned {fd:#x}");
    let mut buf = alloc::vec![0u8; 1024];
    let got = syscall(SYS_GETDENTS64, fd, buf.as_mut_ptr() as u64, 1024, 0);
    check!(got <= 1024, "getdents64({dir}) returned {got:#x}");
    close(fd);
    let (mut out, mut rest) = (Vec::new(), &buf[..got as usize]);
    while rest.len() > 19 {
        let len = usize::from(u16::from_le_bytes([rest[16], rest[17]]));
        check!(len > 19 && len <= rest.len(), "a record of {len} bytes");
        let name = rest[19..len].split(|byte| *byte == 0).next();
        out.push(String::from_utf8_lossy(name.unwrap_or(&[])).into_owned());
        rest = &rest[len..];
    }
    Ok(out)
}

/// `/dev` names the directory and it lists its objects; both tables have it.
fn listing() -> Result<(), String> {
    let data = Data::new(0)?;
    check!(names("/dev")?.iter().any(|name| name == "shm"), "/dev");
    close(object("listed", 1)?);
    check!(
        names(fhs::mount::SHM)? == [".", "..", "listed"],
        "its names"
    );
    check!(shm_unlink("listed") == 0, "shm_unlink");
    check!(names(fhs::mount::SHM)? == [".", ".."], "after");
    check!(
        errno(path_call(SYS_UNLINK, fhs::mount::SHM, 0)) != 0,
        "the directory itself was removed"
    );
    data.check_clean()
}

/// A link among the objects leads on for `open`, and never for `shm_open`.
fn links() -> Result<(), String> {
    const SYS_SYMLINK: u64 = 88;
    const ELOOP: u64 = 40;
    let data = Data::new(0)?;
    put("/tmp/target", b"through")?;
    let (target, link) = (cstr("/tmp/target"), cstr(&at("link")));
    let made = syscall(
        SYS_SYMLINK,
        target.as_ptr() as u64,
        link.as_ptr() as u64,
        0,
        0,
    );
    check!(made == 0, "symlink returned {made:#x}");
    check!(slurp(&at("link"))? == b"through", "open");
    check!(errno(shm_open("link", O_RDWR, 0)) == ELOOP, "shm_open");
    check!(shm_unlink("link") == 0, "shm_unlink");
    check!(slurp("/tmp/target")? == b"through", "the target went");
    check!(path_call(SYS_UNLINK, "/tmp/target", 0) == 0, "unlink");
    data.check_clean()
}

/// The mode says who opens an object, and only its owner removes it.
fn owners() -> Result<(), String> {
    let data = Data::new(0)?;
    let me = task::current();
    credentials::set(me, USER);
    close(object("mine", 1)?);
    let fd = shm_open("open", O_CREAT | O_RDWR, 0o666);
    check!(fd < 64, "shm_open returned {fd:#x}");
    close(fd);
    check!(
        path_call(90, &at("open"), 0o666) == 0,
        "chmod, whatever the umask"
    );
    credentials::set(me, OTHER);
    check!(
        errno(shm_open("mine", O_RDONLY, 0)) == EACCES,
        "0600 opened"
    );
    let fd = shm_open("open", O_RDWR, 0);
    check!(fd < 64, "0666 refused: {fd:#x}");
    close(fd);
    // The sticky directory: writing to an object is not owning its name.
    for name in ["mine", "open"] {
        let got = errno(shm_unlink(name));
        check!(got == EPERM || got == EACCES, "{name} removed: {got}");
    }
    credentials::set(me, USER);
    check!(shm_unlink("mine") == 0 && shm_unlink("open") == 0, "owner");
    data.check_clean()
}

/// Filling one leaves room in the other, and a full `/dev/shm` says so.
fn apart_from_tmp() -> Result<(), String> {
    let data = Data::new(0)?;
    let fd = object("big", 1)?;
    let cap = crate::limits::shared_memory_max();
    check!(
        errno(ftruncate(fd, cap + PAGE_SIZE)) == ENOSPC,
        "past the limit"
    );
    check!(fstat_size(fd)? == PAGE_SIZE, "a refusal changed the size");
    check!(ftruncate(fd, cap / 4) == 0, "a quarter of it");
    // Grown in pieces around what is there.
    check!(pwrite(fd, b"kept", 0) == 4, "pwrite");
    check!(ftruncate(fd, cap / 3) == 0, "a third of it");
    let ends = [(0, *b"kept"), (cap / 4 - 2, [0; 4]), (cap / 3 - 4, [0; 4])];
    for (offset, want) in ends {
        check!(
            pread(fd, 4, offset).as_deref() == Ok(&want[..]),
            "at {offset}"
        );
    }
    put("/tmp/beside", b"fits")?;
    check!(path_call(SYS_UNLINK, "/tmp/beside", 0) == 0, "unlink");
    close(fd);
    check!(shm_unlink("big") == 0, "shm_unlink");
    data.check_clean()
}
