//! Programs on WebAssembly (stage WA2b): the loader's checks on module
//! bytes, the program memory's handle, and the kernel stack's guard.
//!
//! A program memory is the host's, on the task's own Worker; the suite runs
//! on the boot Worker, where no program is loaded, so these cases check
//! what the kernel decides on its own: which bytes the loader takes, that a
//! program space refuses kernel frames and shows no page off its Worker,
//! and that a space gives its module back when it is freed (the soak counts
//! the module's references to catch a leak). The end-to-end path, a module
//! instantiated with `lazyos.syscall` bound to the kernel's export, is
//! `tools/wasm/boot.py`'s boot.

use alloc::sync::Arc;
use alloc::vec::Vec;

use super::*;
use crate::arch::aspace::{self, AddressSpace};
use crate::mem::aspace::{Kind, Leaf, MapError, Prot};
use crate::mem::{PhysAddr, PAGE_SIZE};
use crate::process::image;

pub const CASES: &[(&str, Test)] = &[
    (
        "wasm_loader_takes_a_program_module",
        loader_takes_a_program_module,
    ),
    (
        "wasm_loader_refuses_hostile_bytes",
        loader_refuses_hostile_bytes,
    ),
    ("wasm_program_space_is_its_own", program_space_is_its_own),
    ("wasm_program_space_soak", program_space_soak),
    ("wasm_kernel_stack_guard", kernel_stack_guard),
    ("wasm_kernel_stack_canary", kernel_stack_canary),
];

/// The smallest program module: the `lazyos.syscall` import, a `_start`
/// that returns, a memory of 17 pages growing to 1024 (64 MiB, the most a
/// native program may declare; the maximum's LEB128 padded to the three
/// bytes of `libs/wasmprog`'s fixture, `Parts::good`, whose 16384 it
/// replaces), both exported.
pub(super) const MODULE: [u8; 84] = [
    0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, 0x01, 0x0f, 0x02, 0x60, 0x07, 0x7e, 0x7e, 0x7e,
    0x7e, 0x7e, 0x7e, 0x7e, 0x01, 0x7e, 0x60, 0x00, 0x00, 0x02, 0x12, 0x01, 0x06, 0x6c, 0x61, 0x7a,
    0x79, 0x6f, 0x73, 0x07, 0x73, 0x79, 0x73, 0x63, 0x61, 0x6c, 0x6c, 0x00, 0x00, 0x03, 0x02, 0x01,
    0x01, 0x05, 0x06, 0x01, 0x01, 0x11, 0x80, 0x88, 0x00, 0x07, 0x13, 0x02, 0x06, 0x6d, 0x65, 0x6d,
    0x6f, 0x72, 0x79, 0x02, 0x00, 0x06, 0x5f, 0x73, 0x74, 0x61, 0x72, 0x74, 0x00, 0x01, 0x0a, 0x04,
    0x01, 0x02, 0x00, 0x0b,
];
/// Where the module's heap starts: the end of its 17 initial pages.
const INITIAL_BYTES: u64 = 17 * 65536;
/// What loading [`MODULE`] reserves of its uid's quota: its maximum.
pub(super) const MAX_BYTES: u64 = 1024 * 65536;
/// What the loader finds [`MODULE`] to be.
const NATIVE: wasmprog::Program = wasmprog::Program {
    kind: wasmprog::Kind::Native,
    min_pages: 17,
    max_pages: 1024,
    threads: false,
};

/// A fresh, empty space, or the case fails.
pub(super) fn fresh() -> Result<AddressSpace, String> {
    aspace::new_space(aspace::loaded()).ok_or_else(|| "no space left".into())
}

/// The uid the cases charge programs to: nobody's, so a leak shows.
pub(super) const UID: u32 = 0x5a5a;

/// Give `space` back, with its quota charge (`mem::free_user_table` does
/// both for a task's space).
pub(super) fn release(space: AddressSpace) -> Result<(), String> {
    crate::quota::forget_address_space(space);
    // SAFETY: `space` is a space this case created; its table is empty (a
    // program space never maps) and no Worker runs on it.
    ensure(
        unsafe { aspace::free_root(space) },
        "the space was not live",
    )
}

fn ensure(ok: bool, what: &str) -> Result<(), String> {
    if ok {
        Ok(())
    } else {
        Err(what.into())
    }
}

/// A good module loads into a fresh space, once, its uid charged its
/// memory's maximum and its bytes, and the heap starts at the end of its
/// initial memory.
fn loader_takes_a_program_module() -> Result<(), String> {
    let space = fresh()?;
    let before = crate::quota::usage(UID, crate::quota::Resource::UserMemory);
    let heap = image::load_module(space, &MODULE[..], UID, wasmprog::Kind::Native)
        .map_err(String::from)?;
    let charged = crate::quota::usage(UID, crate::quota::Resource::UserMemory) - before;
    ensure(
        charged == MAX_BYTES + MODULE.len() as u64,
        "the program's memory maximum and module were not charged",
    )?;
    ensure(
        heap == INITIAL_BYTES,
        "the heap does not start at the memory's end",
    )?;
    ensure(
        aspace::program_module(space).is_some(),
        "the space lost its module",
    )?;
    let again = image::load_module(space, &MODULE[..], UID, wasmprog::Kind::Native);
    ensure(again.is_err(), "a second module loaded into one space")?;
    // The first task on the space starts its program; a second (a thread)
    // finds none.
    ensure(
        aspace::start_program(space).is_some(),
        "the first start found no program",
    )?;
    ensure(
        aspace::start_program(space).is_none(),
        "a space started its program twice",
    )?;
    ensure(
        image::load_module(space, &MODULE[..], UID, wasmprog::Kind::Native).is_err(),
        "a started space took another module",
    )?;
    release(space)?;
    ensure(
        crate::quota::usage(UID, crate::quota::Resource::UserMemory) == before,
        "freeing the space did not refund its charge",
    )
}

/// Bytes off the contract are refused before the space is touched: every
/// truncation, a flipped byte in each section header, the wrong import,
/// and a memory above the loader's ceiling.
fn loader_refuses_hostile_bytes() -> Result<(), String> {
    let space = fresh()?;
    // Every truncation: even the one ending before the code section lacks
    // `_start`'s body.
    for cut in 0..MODULE.len() {
        if image::load_module(space, &MODULE[..cut], UID, wasmprog::Kind::Native).is_ok() {
            return Err(alloc::format!("a module cut at {cut} loaded"));
        }
    }
    let mut renamed = MODULE;
    renamed[36] = b'X'; // `syscall` becomes `Xyscall`.
    ensure(
        image::load_module(space, &renamed[..], UID, wasmprog::Kind::Native).is_err(),
        "a foreign import loaded",
    )?;
    let mut huge = MODULE;
    huge[56] = 0x02; // The maximum becomes 32768 pages, over the ceiling.
    ensure(
        image::load_module(space, &huge[..], UID, wasmprog::Kind::Native).is_err(),
        "a 2 GiB memory loaded",
    )?;
    ensure(
        aspace::program_module(space).is_none(),
        "a refused module stuck",
    )?;
    release(space)?;
    // Every byte flipped, each on a fresh space: refused, or (a name byte
    // that stays valid) taken; never a panic, and the space always frees.
    for at in 0..MODULE.len() {
        let space = fresh()?;
        let mut bytes = MODULE;
        bytes[at] ^= 0xff;
        let _ = image::load_module(space, &bytes[..], UID, wasmprog::Kind::Native);
        release(space)?;
    }
    Ok(())
}

/// A program space takes no kernel frame, shows no page on a Worker that
/// is not its program's (this one), and refuses a second module.
fn program_space_is_its_own() -> Result<(), String> {
    let space = fresh()?;
    let module = Arc::new(MODULE.to_vec());
    ensure(
        aspace::attach_program(space, module.clone(), NATIVE, INITIAL_BYTES),
        "attach refused",
    )?;
    ensure(
        !aspace::attach_program(space, module.clone(), NATIVE, INITIAL_BYTES),
        "attached twice",
    )?;
    ensure(
        !aspace::attach_program(aspace::loaded(), module, NATIVE, INITIAL_BYTES),
        "the boot space took a module",
    )?;
    let prot = Prot {
        write: true,
        exec: false,
        user: true,
    };
    let leaf = Leaf::new(PhysAddr::new(0x2000_0000), prot, Kind::Anon);
    ensure(
        matches!(
            aspace::map(space, PAGE_SIZE, &leaf),
            Err(MapError::NoFrames)
        ),
        "a program space mapped a kernel frame",
    )?;
    for va in [0, PAGE_SIZE, INITIAL_BYTES - 1, u64::from(u32::MAX)] {
        ensure(
            aspace::leaf(space, va).is_none(),
            "a program page showed on another Worker",
        )?;
        ensure(
            aspace::query(space, va).is_none(),
            "a program page answered a query",
        )?;
    }
    ensure(
        !aspace::grow_private(space, 1 << 20),
        "another Worker grew the memory",
    )?;
    release(space)
}

/// Spaces created, given a module and freed many times: the module's last
/// reference is the test's own at the end (the slot dropped its copy), and
/// the space table has every slot back.
fn program_space_soak() -> Result<(), String> {
    const ROUNDS: usize = 4096;
    let module = Arc::new(MODULE.to_vec());
    let mut held = Vec::new();
    for round in 0..ROUNDS {
        let space = fresh()?;
        ensure(
            aspace::attach_program(space, module.clone(), NATIVE, INITIAL_BYTES),
            "attach refused",
        )?;
        // Hold a handful at a time, so slots are reused out of order.
        held.push(space);
        if held.len() == 8 || round + 1 == ROUNDS {
            while let Some(space) = held.pop() {
                release(space)?;
            }
        }
    }
    ensure(
        Arc::strong_count(&module) == 1,
        "a freed space kept its module",
    )?;
    let space = fresh()?;
    ensure(
        aspace::program_module(space).is_none(),
        "a reused slot kept a module",
    )?;
    release(space)
}

/// The guard's arithmetic: a stack pointer inside the stack and above the
/// guard passes; one in the guard, below the bottom or at or above the top
/// is an overflow; a stack near address 0 does not wrap.
fn kernel_stack_guard() -> Result<(), String> {
    use crate::arch::stack_overflowed_for_test as overflowed;
    let guard = crate::arch::STACK_GUARD;
    let (bottom, top) = (0x10_0000u64, 0x10_0000 + crate::task::KSTACK_SIZE as u64);
    ensure(
        !overflowed(top - 16, bottom, top),
        "a shallow stack overflowed",
    )?;
    ensure(
        !overflowed(bottom + guard, bottom, top),
        "the guard's edge overflowed",
    )?;
    ensure(
        overflowed(bottom + guard - 1, bottom, top),
        "the guard passed",
    )?;
    ensure(
        overflowed(bottom - 1, bottom, top),
        "below the stack passed",
    )?;
    ensure(overflowed(top, bottom, top), "the top passed")?;
    ensure(overflowed(u64::MAX, bottom, top), "a wild pointer passed")?;
    ensure(overflowed(16, 0, 64 * 1024), "a stack at 0 wrapped")
}

/// The canary: armed on a stack-sized buffer it holds; a write over the
/// stack's lowest word (a call that ran past the bottom) is seen, and so is
/// a canary copied from another stack. The task running this case had its
/// own stack armed when it started.
fn kernel_stack_canary() -> Result<(), String> {
    use crate::arch::{stack_arm_for_test as arm, stack_intact_for_test as intact};
    let size = crate::task::KSTACK_SIZE;
    let mut stack: Vec<u64> = Vec::new();
    stack
        .try_reserve_exact(size / 8)
        .map_err(|_| String::from("no memory for a stack"))?;
    stack.resize(size / 8, 0);
    let top = stack.as_ptr() as u64 + size as u64;
    ensure(!intact(top), "a zeroed stack passed as armed")?;
    arm(top);
    ensure(intact(top), "an armed stack lost its canary")?;
    let armed = stack[0];
    // A deep call's frame written over the bottom.
    stack[0] = 0xdead_beef;
    ensure(!intact(top), "an overwritten canary passed")?;
    // Another stack's canary does not pass here.
    stack[0] = armed ^ 0x1_0000;
    ensure(!intact(top), "another stack's canary passed")?;
    let mine = crate::task::kstack_top(crate::task::current());
    ensure(
        mine == 0 || intact(mine),
        "the running task's stack is not armed",
    )
}
