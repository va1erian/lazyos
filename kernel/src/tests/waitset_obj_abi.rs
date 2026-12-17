//! The notification and wait-set ops through the real `messenger` gate,
//! with the argument blocks in mapped user memory: the decoding, the user
//! pointer checks and the errno of each refusal (`ipc::syscalls::waitop`).

use super::super::notify_suite::fresh;
use super::*;
use crate::ipc::syscalls::{
    MsgArgs, MsgResult, NOTIFY_PEEK, OP_CLOSE_HANDLE, OP_NOTIFY_CREATE, OP_NOTIFY_SIGNAL,
    OP_NOTIFY_TAKE, OP_WAITSET_CREATE, OP_WAITSET_CTL, OP_WAITSET_WAIT, RESULT_SIZE,
    WAIT_CONTROL_SIZE,
};
use crate::mem;
use crate::process;

const SPACE: u64 = 0x0060_0000;
const SPACE_PAGES: u64 = 4;
const ARGS: u64 = SPACE;
const RESULT: u64 = SPACE + 0x100;
const CONTROL: u64 = SPACE + 0x1000;
const READY: u64 = SPACE + 0x2000;
/// An address nothing maps.
const UNMAPPED: u64 = 0x0070_0000;

fn in_space<R>(f: impl FnOnce() -> Result<R, String>) -> Result<R, String> {
    let kernel = mem::active_space();
    let table = mem::new_user_table().ok_or("new_user_table failed")?;
    process::map_range(table, SPACE, SPACE + SPACE_PAGES * mem::PAGE_SIZE)
        .map_err(|e| format!("{e:?}"))?;
    mem::switch_to(table);
    let outcome = f();
    mem::switch_to(kernel);
    mem::free_user_table(table);
    outcome
}

fn write_bytes(va: u64, bytes: &[u8]) {
    // SAFETY: the scratch pages are mapped writable while installed.
    unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), va as *mut u8, bytes.len()) };
}

fn read_bytes(va: u64, len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len];
    // SAFETY: the scratch pages are mapped readable while installed.
    unsafe { core::ptr::copy_nonoverlapping(va as *const u8, out.as_mut_ptr(), len) };
    out
}

/// One op; `Ok(result)` or `Err(errno)`.
fn op(code: u64, args: MsgArgs) -> Result<MsgResult, i64> {
    write_bytes(ARGS, &args.to_bytes());
    let raw = process::dispatch_for_test(5, code, ARGS, RESULT) as i64;
    if raw < 0 {
        return Err(-raw);
    }
    MsgResult::from_bytes(&read_bytes(RESULT, RESULT_SIZE)).ok_or(0)
}

fn control(op_code: u32, kind: u32, source: u64, token: u64, reserved: u32) -> [u8; 32] {
    let mut block = [0u8; 32];
    block[0..4].copy_from_slice(&op_code.to_le_bytes());
    block[4..8].copy_from_slice(&kind.to_le_bytes());
    block[8..16].copy_from_slice(&source.to_le_bytes());
    block[16..24].copy_from_slice(&token.to_le_bytes());
    block[24..28].copy_from_slice(&READABLE.to_le_bytes());
    block[28..32].copy_from_slice(&reserved.to_le_bytes());
    block
}

fn ctl(set: u64, block: &[u8], len: u64) -> Result<MsgResult, i64> {
    write_bytes(CONTROL, block);
    op(
        OP_WAITSET_CTL,
        MsgArgs {
            handle: set,
            parcel_ptr: CONTROL,
            parcel_len: len,
            ..MsgArgs::default()
        },
    )
}

fn wait(set: u64, buf: u64, cap: u64, deadline: u64) -> Result<MsgResult, i64> {
    op(
        OP_WAITSET_WAIT,
        MsgArgs {
            handle: set,
            buf_ptr: buf,
            buf_cap: cap,
            deadline,
            ..MsgArgs::default()
        },
    )
}

/// Create, signal, peek, take, add, wait and close through the gate, and
/// every malformed block or pointer refused with its errno.
pub fn waitset_abi() -> Result<(), String> {
    fresh()?;
    let before = counts();
    in_space(|| {
        let created =
            op(OP_NOTIFY_CREATE, MsgArgs::default()).map_err(|e| format!("create: {e}"))?;
        let (wait_end, signal) = (created.value, created.aux);
        let signal_with = |bits| {
            op(
                OP_NOTIFY_SIGNAL,
                MsgArgs {
                    handle: signal,
                    txn_id: bits,
                    ..MsgArgs::default()
                },
            )
        };
        let take = |flags| {
            op(
                OP_NOTIFY_TAKE,
                MsgArgs {
                    handle: wait_end,
                    flags,
                    ..MsgArgs::default()
                },
            )
            .map(|r| r.value)
        };
        signal_with(6).map_err(|e| format!("signal: {e}"))?;
        check!(
            take(NOTIFY_PEEK) == Ok(6),
            "peek gave {:?}",
            take(NOTIFY_PEEK)
        );
        check!(
            take(2) == Err(errno::EINVAL),
            "an unknown take flag was accepted"
        );
        check!(take(0) == Ok(6), "take lost the word");
        // No bits is the liveness probe: accepted, and the word unchanged.
        check!(
            signal_with(0).is_ok(),
            "the zero-bit probe was refused: {:?}",
            signal_with(0)
        );
        check!(take(NOTIFY_PEEK) == Ok(0), "the probe set bits");

        let set = op(OP_WAITSET_CREATE, MsgArgs::default())
            .map_err(|e| format!("set: {e}"))?
            .value;
        let good = control(1, SOURCE_NOTIFY, wait_end, 77, 0);
        check!(
            ctl(set, &good, WAIT_CONTROL_SIZE as u64 - 1).err() == Some(errno::EINVAL),
            "a short control block was accepted"
        );
        check!(
            ctl(set, &control(1, SOURCE_NOTIFY, wait_end, 77, 1), 32).err() == Some(errno::EINVAL),
            "a reserved word was accepted"
        );
        check!(
            ctl(set, &control(9, SOURCE_NOTIFY, wait_end, 77, 0), 32).err() == Some(errno::EINVAL),
            "an unknown control op was accepted"
        );
        let unmapped = op(
            OP_WAITSET_CTL,
            MsgArgs {
                handle: set,
                parcel_ptr: UNMAPPED,
                parcel_len: 32,
                ..MsgArgs::default()
            },
        );
        check!(
            unmapped.err() == Some(errno::EFAULT),
            "an unmapped block: {unmapped:?}"
        );
        ctl(set, &good, 32).map_err(|e| format!("add: {e}"))?;

        check!(
            wait(set, READY, 15, 1).err() == Some(errno::EINVAL),
            "a buffer with no room for a record"
        );
        check!(
            wait(set, UNMAPPED, 64, 1).err() == Some(errno::EFAULT),
            "an unmapped ready buffer"
        );
        check!(
            wait(set, READY, 64, 1).err() == Some(errno::ETIMEDOUT),
            "an idle set did not time out"
        );
        signal_with(1).map_err(|e| format!("signal: {e}"))?;
        let got = wait(set, READY, 64, 1).map_err(|e| format!("wait: {e}"))?;
        let record = read_bytes(READY, 16);
        let token = u64::from_le_bytes(record[..8].try_into().map_err(|_| "record")?);
        let events = u32::from_le_bytes(record[8..12].try_into().map_err(|_| "record")?);
        check!(
            got.value == 1 && got.bytes == 16 && token == 77 && events == READABLE,
            "reported {} records, token {token}, events {events}",
            got.value
        );
        for handle in [set, wait_end, signal] {
            op(
                OP_CLOSE_HANDLE,
                MsgArgs {
                    handle,
                    ..MsgArgs::default()
                },
            )
            .map_err(|e| format!("close {handle}: {e}"))?;
        }
        Ok(())
    })?;
    check!(counts() == before, "leaked: {:?} -> {:?}", before, counts());
    Ok(())
}

/// A source that goes while it is an item: the item reports a hang-up, and
/// an object made in its slot afterwards never reaches the old set.
pub fn waitset_gone_sources() -> Result<(), String> {
    fresh()?;
    let before = counts();
    let set = objects::set_create().map_err(|e| format!("set: {e}"))?;
    let (client, server) = channels::create().map_err(|e| format!("{e:?}"))?;
    let (wait_end, signal) = objects::notify_create().map_err(|e| format!("notify: {e}"))?;
    add(set, SOURCE_ENDPOINT, server, 1)?;
    add(set, SOURCE_NOTIFY, wait_end, 2)?;
    channels::close_endpoint(server).map_err(|e| format!("{e:?}"))?;
    objects::close_handle(wait_end).map_err(|e| format!("close: {e}"))?;
    objects::close_handle(signal).map_err(|e| format!("close: {e}"))?;
    check!(
        look(set) == Ok(vec![(1, HANGUP), (2, HANGUP)]),
        "gone sources: {:?}",
        look(set)
    );
    // The freed slot is reused at once (the free list); its new object is
    // signalled, and the old item must stay a hang-up, never readable.
    let (again_wait, again_signal) =
        objects::notify_create().map_err(|e| format!("notify: {e}"))?;
    objects::notify_signal(again_signal, 1).map_err(|e| format!("signal: {e}"))?;
    check!(
        look(set) == Ok(vec![(1, HANGUP), (2, HANGUP)]),
        "a recycled slot reached the old set: {:?}",
        look(set)
    );
    for handle in [set, again_wait, again_signal] {
        objects::close_handle(handle).map_err(|e| format!("close: {e}"))?;
    }
    channels::close_endpoint(client).map_err(|e| format!("{e:?}"))?;
    check!(counts() == before, "leaked: {:?} -> {:?}", before, counts());
    Ok(())
}
