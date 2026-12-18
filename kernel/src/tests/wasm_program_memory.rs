//! A program's memory on WebAssembly (stage WA2b): what it grows by itself
//! (`memory.grow`, which no syscall sees) is charged to its uid at its next
//! call or when it ends, and a program the quota refuses is killed; its
//! break never comes down; the loader keeps the heap's reserve.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::wasm_common::KILLED;
use super::wasm_modules::{self, CLOCK, EXIT};
use super::wasm_program::{fresh, release, MODULE, UID as LOADER_UID};
use super::*;
use crate::ipc::credentials::{self, Cred};
use crate::process::{image, loader};
use crate::quota::{self, Resource};
use crate::task::{self, TaskState};

pub const CASES: &[(&str, Test)] = &[
    ("wasm_program_self_grow_charged", self_grow_charged),
    ("wasm_program_self_grow_over_quota", self_grow_over_quota),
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
/// A program the quota refused: killed by `SIGKILL`.
/// Rounds of the self-grow soak.
const ROUNDS: usize = 50;

fn usage() -> u64 {
    quota::usage(UID, Resource::UserMemory)
}

/// Run `module` as a child of the suite's task under [`UID`]; its status,
/// and what [`UID`] was charged once it ended, before it was reaped. Its
/// space's charge must all come back at the reap, and its Worker be let go
/// then (`exec::reaped`), not when the slot is next handed out.
fn run_as_uid(module: &[u8]) -> Result<(u64, u64), String> {
    task::register_kernel();
    task::harness::switch_current(task::KERNEL_TASK);
    let before = usage();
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
    let status = task::reap_child_slot(child);
    check!(
        !crate::arch::exec::worker_held(child),
        "the reap left the program's Worker held"
    );
    check!(
        usage() == before,
        "the reap left {} bytes charged",
        usage().saturating_sub(before)
    );
    Ok((status.ok_or("the program could not be reaped")?, held))
}

/// Grown by itself, then calls ending in `exit` (it never returns, so
/// only the gate can charge it, before the call runs). Grown by itself,
/// then returning: the end charges it. Many rounds, each charged exactly
/// once, every charge back at each reap.
fn self_grow_charged() -> Result<(), String> {
    let calling = wasm_modules::grow_then_calls(GROW_PAGES, &[(CLOCK, 0), (EXIT, 0)]);
    let returning = wasm_modules::grow_then_calls(GROW_PAGES, &[]);
    for round in 0..ROUNDS {
        for (what, module) in [("calling", &calling), ("returning", &returning)] {
            let (status, held) = run_as_uid(module)?;
            check!(status == 0, "round {round}: {what}: status {status}");
            check!(
                held == GROWN,
                "round {round}: {what}: {held} bytes charged for {GROWN} grown"
            );
        }
    }
    Ok(())
}

/// The same programs under a quota smaller than their growth: killed, at
/// the call or at the end. Their growth is charged past the limit while
/// they wait unreaped (their memory is still held), and all of it comes
/// back at the reap.
fn self_grow_over_quota() -> Result<(), String> {
    let limit = quota::limit(UID, Resource::UserMemory);
    quota::set_limit(UID, Resource::UserMemory, usage() + GROWN / 2);
    let result = (|| {
        let calling = wasm_modules::grow_then_calls(GROW_PAGES, &[(CLOCK, 0), (EXIT, 0)]);
        let returning = wasm_modules::grow_then_calls(GROW_PAGES, &[]);
        for (what, module) in [("calling", calling), ("returning", returning)] {
            let (status, held) = run_as_uid(&module)?;
            check!(status == KILLED, "{what}: over its quota it ended {status}");
            check!(
                held == GROWN,
                "{what}: unreaped, {held} bytes charged for {GROWN} grown"
            );
        }
        Ok(())
    })();
    quota::set_limit(UID, Resource::UserMemory, limit);
    result
}

/// `sbrk` with a negative step is refused, so no break comes down over
/// bytes the program wrote (its memory keeps them: nothing would zero
/// them for the next `sbrk` up). The program traps otherwise.
fn sbrk_never_shrinks() -> Result<(), String> {
    let (status, _) = run_as_uid(&wasm_modules::sbrk_down())?;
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
