//! `spawnv` with preopens (syscall 31, `personality::PREOPENS`, stage
//! WA4a): the request words 20-22 a WASI child's directories come in, on
//! the one backend that takes them. The block is real user memory
//! (`UserBuf`), as a program's call would hand it: an overlong count or
//! block is `-E2BIG`, a pointer to no memory `-EFAULT`, and a good block
//! starts a child that finds its preopen at fd 3. None leaves a preopen
//! record behind.

use alloc::vec::Vec;

use super::userbuf::UserBuf;
use super::wasm_common::reap_status;
use super::wasm_wasi::{call, parent, passed, script, with_tmp, ENV, OUT};
use super::wasm_wasi_modules::Arg::I32;
use super::*;
use crate::process::preopens::{self, BLOCK_MAX, COUNT_MAX};
use crate::process::spawnv::{personality, E2BIG, REQ_WORDS_FULL};

pub const CASES: &[(&str, Test)] = &[("wasm_spawnv_preopens", preopens_through_spawnv)];

const SYS_SPAWNV: u64 = 31;
const EFAULT: i64 = 14;
/// Where the program is, on the case's own `/tmp` (`with_tmp`).
const PROGRAM: &str = "/tmp/prestat";
/// The request block, then its strings, in one user buffer.
const PATH_AT: u64 = 0x200;
const ARGV_AT: u64 = 0x300;
const ENVP_AT: u64 = 0x400;
const OPENS_AT: u64 = 0x500;
/// Past the buffer's mapped pages, inside its own unmapped slot.
const NOWHERE: u64 = 0x8_0000;

/// The request words: a Linux child with preopens, its blocks at the
/// buffer's offsets, and `opens` (pointer, length, count) as given.
fn words(buffer: &UserBuf, opens: (u64, u64, u64)) -> [u64; REQ_WORDS_FULL] {
    let at = |offset| buffer.addr() + offset;
    let mut words = [0u64; REQ_WORDS_FULL];
    words[..10].copy_from_slice(&[
        at(PATH_AT),
        PROGRAM.len() as u64,
        at(ARGV_AT),
        b"prestat\0".len() as u64,
        1,
        at(ENVP_AT),
        ENV[0].len() as u64 + 1,
        1,
        personality::LINUX | personality::PREOPENS,
        0,
    ]);
    words[20..].copy_from_slice(&[opens.0, opens.1, opens.2]);
    words
}

/// Issue the request with `opens` laid in `buffer`: the syscall's answer.
fn spawn(buffer: &UserBuf, opens: (u64, u64, u64)) -> Result<u64, String> {
    let bytes: Vec<u8> = words(buffer, opens)
        .iter()
        .flat_map(|w| w.to_le_bytes())
        .collect();
    buffer.write(0, &bytes)?;
    Ok(process::dispatch_for_test(SYS_SPAWNV, buffer.addr(), 0, 0))
}

/// The preopen records and the WASI descriptors open on them.
fn records() -> (usize, usize) {
    (
        preopens::live_count(),
        crate::process::linux::wasi::preopens_open(),
    )
}

fn preopens_through_spawnv() -> Result<(), String> {
    parent();
    with_tmp(|| {
        let fail = |error| alloc::format!("{error:?}");
        let id = crate::fs::vfs::Id::ROOT;
        let prestat = script(
            &["fd_prestat_get", "proc_exit"],
            &[call(
                "fd_prestat_get",
                &[I32(3), I32(OUT as i32)],
                wasiabi::errno::SUCCESS,
            )],
        );
        crate::fs::abi_create(id, PROGRAM, 0o755).map_err(fail)?;
        crate::fs::abi_write(id, PROGRAM, 0, &prestat).map_err(fail)?;
        let buffer = UserBuf::new(2 * PAGE_SIZE as usize)?;
        buffer.write(PATH_AT as usize, PROGRAM.as_bytes())?;
        buffer.write(ARGV_AT as usize, b"prestat\0")?;
        buffer.write(ENVP_AT as usize, &[ENV[0], b"\0"].concat())?;
        buffer.write(OPENS_AT as usize, b"/tmp\0")?;
        let opens = buffer.addr() + OPENS_AT;
        let before = records();
        let refusals = [
            ("count", (opens, 5, COUNT_MAX + 1), E2BIG),
            ("length", (opens, BLOCK_MAX + 1, 1), E2BIG),
            ("pointer", (buffer.addr() + NOWHERE, 5, 1), EFAULT),
        ];
        for (what, words, errno) in refusals {
            let code = spawn(&buffer, words)?;
            check!(
                code == (errno as u64).wrapping_neg(),
                "an overlong or unreadable {what}: returned {code:#x}, expected -{errno}"
            );
        }
        check!(records() == before, "a refusal kept a preopen record");
        let child = spawn(&buffer, (opens, 5, 1))?;
        check!(child < 1 << 16, "a good block was refused: {child:#x}");
        passed("prestat", reap_status(child as usize, "spawned child")?)?;
        task::reclaim_pending();
        check!(
            records() == before,
            "the child left its preopen: before {before:?}, after {:?}",
            records()
        );
        Ok(())
    })
}
