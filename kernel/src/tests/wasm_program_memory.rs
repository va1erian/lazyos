//! A program's memory on WebAssembly (stage WA2b, the review's reservation):
//! a native program's uid is charged the memory's whole maximum when it
//! loads, since what it grows by itself (`memory.grow`) no syscall sees,
//! so that growth charges nothing more, and a uid whose quota cannot hold
//! the maximum is refused the program; a native maximum past 64 MiB is
//! refused and a WASI one capped at 256 MiB, of which a WASI program is
//! charged its initial memory (its growth is routed to the kernel and
//! charged as it happens, `wasm_wasi_quota`); its break never comes down;
//! the loader keeps the heap's reserve.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::wasm_modules::{self, CLOCK, EXIT};
use super::wasm_program::{fresh, release, MAX_BYTES, MODULE, UID as LOADER_UID};
use super::*;
use crate::ipc::credentials::{self, Cred};
use crate::process::{image, loader};
use crate::quota::{self, Resource};
use crate::task::{self, TaskState};

pub const CASES: &[(&str, Test)] = &[
    ("wasm_program_self_grow_reserved", self_grow_reserved),
    ("wasm_program_reserve_over_quota", reserve_over_quota),
    ("wasm_program_memory_caps", memory_caps),
    ("wasm_program_sbrk_never_shrinks", sbrk_never_shrinks),
    (
        "wasm_program_module_keeps_heap_reserve",
        module_keeps_heap_reserve,
    ),
];

/// A uid of these cases' own, so its quota shows only their programs.
const UID: u32 = 0x5a5c;
/// What the programs grow by themselves: 16 pages, 1 MiB.
const GROW_PAGES: u32 = 16;
const GROWN: u64 = GROW_PAGES as u64 * 65536;
/// Rounds of the self-grow soak.
const ROUNDS: usize = 50;

fn usage() -> u64 {
    quota::usage(UID, Resource::UserMemory)
}

/// What root, which loads the cases' programs (they take [`UID`] only
/// once spawned), is charged.
fn root_usage() -> u64 {
    quota::usage(0, Resource::UserMemory)
}

/// Run `module` as a child of the suite's task under [`UID`]; its status,
/// and what [`UID`] and root (its loader) were charged once it ended,
/// before it was reaped. Its space's charges must all come back at the
/// reap, and its Worker be let go then (`exec::reaped`), not when the slot
/// is next handed out.
fn run_as_uid(module: &[u8]) -> Result<(u64, u64, u64), String> {
    task::register_kernel();
    task::harness::switch_current(task::KERNEL_TASK);
    let before = usage();
    let root_before = root_usage();
    let child = task::spawn_child("wasmmem", module).map_err(String::from)?;
    // Its own uid, before it first runs: what it grows is that uid's.
    credentials::set(child, Cred::new(UID, UID, 0, 0, 0));
    let mut done = false;
    for _ in 0..2_000 {
        if task::harness::state(child) == Some(TaskState::Done) {
            done = true;
            break;
        }
        task::wait_sleep(task::ticks() + 1);
    }
    check!(done, "the program never ended");
    check!(
        crate::arch::exec::worker_held(child),
        "an unreaped program's Worker was already let go"
    );
    let held = usage().saturating_sub(before);
    let root_held = root_usage().saturating_sub(root_before);
    let status = task::reap_child_slot(child);
    check!(
        !crate::arch::exec::worker_held(child),
        "the reap left the program's Worker held"
    );
    check!(
        usage() == before && root_usage() == root_before,
        "the reap left {} and {} bytes charged",
        usage().saturating_sub(before),
        root_usage().saturating_sub(root_before)
    );
    Ok((
        status.ok_or("the program could not be reaped")?,
        held,
        root_held,
    ))
}

/// Grown by itself, then calls ending in `exit` (it never returns, so
/// only the gate could charge it, before the call runs). Grown by itself,
/// then returning (only the end could). Either way the growth is inside
/// the maximum its loader was charged, so nothing more is charged, and
/// every charge comes back at each reap.
fn self_grow_reserved() -> Result<(), String> {
    let calling = wasm_modules::grow_then_calls(GROW_PAGES, &[(CLOCK, 0), (EXIT, 0)]);
    let returning = wasm_modules::grow_then_calls(GROW_PAGES, &[]);
    for round in 0..ROUNDS {
        for (what, module) in [("calling", &calling), ("returning", &returning)] {
            let (status, held, root_held) = run_as_uid(module)?;
            let reserved = MAX_BYTES + module.len() as u64;
            check!(status == 0, "round {round}: {what}: status {status}");
            check!(
                held == 0 && root_held == reserved,
                "round {round}: {what}: {held} bytes charged past the {root_held} reserved ({reserved} expected) for {GROWN} grown"
            );
        }
    }
    Ok(())
}

/// A uid whose quota cannot hold a program's maximum is refused it when
/// it loads, before anything runs, and is charged nothing; with room for
/// it, the same module loads.
fn reserve_over_quota() -> Result<(), String> {
    // The space first: a failed `fresh` leaves the limit as it was.
    let space = fresh()?;
    let limit = quota::limit(UID, Resource::UserMemory);
    quota::set_limit(UID, Resource::UserMemory, usage() + MAX_BYTES / 2);
    let before = usage();
    let refused = image::load_module(space, &MODULE[..], UID, wasmprog::Kind::Native);
    let after = usage();
    quota::set_limit(UID, Resource::UserMemory, limit);
    let loaded = image::load_module(space, &MODULE[..], UID, wasmprog::Kind::Native);
    release(space)?;
    check!(
        refused == Err(loader::OUT_OF_MEMORY),
        "a maximum past the quota: {refused:?}"
    );
    check!(
        after == before,
        "a refused load charged {} bytes",
        after - before
    );
    check!(
        loaded.is_ok(),
        "with room the module was refused: {loaded:?}"
    );
    check!(usage() == before, "the release left a charge");
    Ok(())
}

/// [`MODULE`] with its memory's maximum set to `pages` (its LEB128 padded
/// to the fixture's three bytes).
fn module_with_max(pages: u32) -> Vec<u8> {
    let mut bytes = MODULE.to_vec();
    let at = bytes
        .windows(3)
        .position(|w| w == [0x80, 0x88, 0x00])
        .unwrap_or(0);
    bytes[at] = 0x80 | (pages & 0x7f) as u8;
    bytes[at + 1] = 0x80 | ((pages >> 7) & 0x7f) as u8;
    bytes[at + 2] = ((pages >> 14) & 0x7f) as u8;
    bytes
}

/// A native program may declare 64 MiB and no more (its memory is its
/// module's, so it cannot be lowered); a WASI program declaring 1 GiB is
/// given 256 MiB, and charged its initial memory (17 pages) only.
fn memory_caps() -> Result<(), String> {
    let cap_pages = (crate::limits::NATIVE_MEMORY_MAX / wasmprog::PAGE_BYTES) as u32;
    let before = usage();
    for (pages, fits) in [(cap_pages, true), (cap_pages + 1, false), (16_384, false)] {
        let space = fresh()?;
        let loaded = image::load_module(
            space,
            &module_with_max(pages)[..],
            UID,
            wasmprog::Kind::Native,
        );
        release(space)?;
        check!(
            loaded.is_ok() == fits,
            "a native maximum of {pages} pages: {loaded:?}"
        );
    }
    let wasi = wasm_modules::wasi_module(&[1], &[Vec::new()]);
    let space = fresh()?;
    let loaded = image::load_module(space, &wasi[..], UID, wasmprog::Kind::Wasi);
    let charged = usage() - before;
    let max = crate::arch::aspace::program_max_pages(space);
    release(space)?;
    check!(loaded.is_ok(), "the WASI module was refused: {loaded:?}");
    let want = 17 * wasmprog::PAGE_BYTES + wasi.len() as u64;
    check!(
        charged == want,
        "a WASI program declaring 1 GiB was charged {charged}, not {want}"
    );
    check!(
        max == Some((crate::limits::WASI_MEMORY_MAX / wasmprog::PAGE_BYTES) as u32),
        "its memory may grow to {max:?} pages"
    );
    check!(usage() == before, "the releases left a charge");
    Ok(())
}

/// `sbrk` with a negative step is refused, so no break comes down over
/// bytes the program wrote (its memory keeps them: nothing would zero
/// them for the next `sbrk` up). The program traps otherwise.
fn sbrk_never_shrinks() -> Result<(), String> {
    let (status, _, _) = run_as_uid(&wasm_modules::sbrk_down())?;
    check!(status == 0, "a break came down: status {status}");
    Ok(())
}

/// A module image of `.0` bytes that is never read: a refusal must come
/// before any byte is.
struct Unread(u64);

impl image::Image for Unread {
    fn len(&self) -> u64 {
        self.0
    }
    fn read_exact_at(&self, _offset: u64, _buf: &mut [u8]) -> Result<(), &'static str> {
        Err(UNREAD)
    }
}

const UNREAD: &str = "the image was read";
/// The largest module the loader takes (`image::MAX_MODULE_BYTES`).
const BIG: u64 = 32 << 20;

/// The loader asks the heap for a module's bytes only while the heap keeps
/// its reserve. With the heap held down to just under the reserve plus a
/// big module, that module is refused before a byte is read, while a small
/// one still loads; with the heap let go, the big one gets as far as its
/// read.
fn module_keeps_heap_reserve() -> Result<(), String> {
    let mut held: Vec<Vec<u8>> = Vec::new();
    while task::heap_keeps_reserve(BIG as usize) && held.len() < 1024 {
        let mut chunk = Vec::new();
        if chunk.try_reserve_exact(1 << 20).is_err() {
            break;
        }
        held.push(chunk);
    }
    let reserved = !task::heap_keeps_reserve(BIG as usize);
    let (big, small) = (fresh()?, fresh()?);
    let refused = image::load_module(big, &Unread(BIG), LOADER_UID, wasmprog::Kind::Native);
    let loaded = image::load_module(small, &MODULE[..], LOADER_UID, wasmprog::Kind::Native);
    drop(held);
    let read = image::load_module(big, &Unread(BIG), LOADER_UID, wasmprog::Kind::Native);
    release(big)?;
    release(small)?;
    check!(reserved, "the heap never came down to its reserve");
    check!(
        refused == Err(loader::OUT_OF_MEMORY),
        "a module past the reserve: {refused:?}"
    );
    check!(loaded.is_ok(), "a small module was refused: {loaded:?}");
    check!(read == Err(UNREAD), "with the heap back: {read:?}");
    Ok(())
}
