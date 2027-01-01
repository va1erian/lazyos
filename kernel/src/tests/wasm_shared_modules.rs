//! Program modules for the shared-buffer cases on WebAssembly (stage WA2c):
//! a writer that creates a buffer and waits for a reader's answer in it, a
//! reader that maps a buffer it was given, and a churn of creates and
//! closes. Each keeps its words at fixed offsets of its memory (below its
//! 17 initial pages, which nothing else uses), so no locals are needed.

use alloc::vec::Vec;

use super::wasm_modules::{module, sleb, uleb, wasi_module, CLOCK, EXIT, MESSENGER, SBRK};
use crate::ipc::syscalls::{self as abi, MsgArgs, MsgResult};
use core::mem::offset_of;

/// The Messenger ops the modules make (`ipc::syscalls::abi`).
const BUFFER_CREATE: i64 = abi::OP_BUFFER_CREATE as i64;
const BUFFER_MAP: i64 = abi::OP_BUFFER_MAP as i64;
const BUFFER_CLOSE: i64 = abi::OP_BUFFER_CLOSE as i64;
const CREATE_PAIR: i64 = abi::OP_CREATE_PAIR as i64;
const RECV: i64 = abi::OP_RECV as i64;

/// Where the modules keep their words.
const ARGS: i32 = 0x1000;
const RESULT: i32 = 0x2000;
const VA: i32 = 0x3000;
const DEADLINE: i32 = 0x3008;
const PAGES: i32 = 0x3010;
const COUNT: i32 = 0x3018;
const FIRST: i32 = 0x3020;
const SECOND: i32 = 0x3028;
const BREAK: i32 = 0x3030;
/// Fields of `MsgArgs` and `MsgResult` (`ipc::syscalls::abi`).
const ARG_HANDLE: u64 = offset_of!(MsgArgs, handle) as u64;
const ARG_SIZE: u64 = offset_of!(MsgArgs, parcel_len) as u64;
const ARG_BUF: u64 = offset_of!(MsgArgs, buf_ptr) as u64;
const ARG_CAP: u64 = offset_of!(MsgArgs, buf_cap) as u64;
const ARG_DEADLINE: u64 = offset_of!(MsgArgs, deadline) as u64;
const RESULT_VALUE: u64 = offset_of!(MsgResult, value) as u64;
const RESULT_AUX: u64 = offset_of!(MsgResult, aux) as u64;

/// Exit statuses the modules give when a check fails.
pub const CALL_FAILED: u64 = 2;
pub const TIMED_OUT: u64 = 3;
pub const WRONG_BYTES: u64 = 4;
pub const GREW: u64 = 6;
pub const NOT_ZEROED: u64 = 7;
pub const LOST_WRITE: u64 = 8;
pub const NEVER_REFUSED: u64 = 9;

/// Where the parker's receive writes its result, inside its copy: past
/// its first 256 KiB, so deep in the copy (`copies/sync.rs`).
pub const RESULT_IN_COPY: u64 = 0x4_0100;
/// The parker's buffer: 512 KiB.
const PARKER_BYTES: i64 = 512 * 1024;
/// A receive buffer outside the copy.
const RECV_BUF: i32 = 0x4000;

/// A function body, one instruction at a time.
#[derive(Default)]
struct Body(Vec<u8>);

impl Body {
    fn i32(&mut self, value: i32) -> &mut Self {
        self.0.push(0x41);
        sleb(i64::from(value), &mut self.0);
        self
    }
    fn i64(&mut self, value: i64) -> &mut Self {
        self.0.push(0x42);
        sleb(value, &mut self.0);
        self
    }
    fn op(&mut self, bytes: &[u8]) -> &mut Self {
        self.0.extend_from_slice(bytes);
        self
    }
    fn load(&mut self, offset: u64) -> &mut Self {
        self.0.extend_from_slice(&[0x29, 0x03]);
        uleb(offset, &mut self.0);
        self
    }
    fn store(&mut self, offset: u64) -> &mut Self {
        self.0.extend_from_slice(&[0x37, 0x03]);
        uleb(offset, &mut self.0);
        self
    }
    /// Push the word at `at`.
    fn word(&mut self, at: i32) -> &mut Self {
        self.i32(at).load(0)
    }
    /// Push the buffer's address (the word at [`VA`]) as a pointer.
    fn va(&mut self) -> &mut Self {
        self.word(VA).op(&[0xa7]) // i32.wrap_i64
    }
    /// `syscall(nr, args...)` (the words left out are 0), its result
    /// left on the stack.
    fn call(&mut self, nr: u64, args: &[i64]) -> &mut Self {
        self.i64(nr as i64);
        for index in 0..6 {
            self.i64(args.get(index).copied().unwrap_or(0));
        }
        self.op(&[0x10, 0x00])
    }
    /// `exit(status)`.
    fn exit(&mut self, status: u64) -> &mut Self {
        self.call(EXIT, &[status as i64]).op(&[0x1a])
    }
    /// If the `i32` condition on the stack is true, `exit(status)`.
    fn exit_if(&mut self, status: u64) -> &mut Self {
        self.op(&[0x04, 0x40]).exit(status).op(&[0x0b])
    }
    /// A Messenger op on [`ARGS`] and [`RESULT`]; `exit(status)` unless it
    /// returned 0.
    fn messenger(&mut self, op: i64, status: u64) -> &mut Self {
        self.call(MESSENGER, &[op, ARGS.into(), RESULT.into()])
            .i64(0)
            .op(&[0x52]) // i64.ne
            .exit_if(status)
    }
    fn module(&self) -> Vec<u8> {
        module(&[1], &[self.0.clone()])
    }
    /// The same code as a WASI program's (`wasm_modules::wasi_module`).
    fn wasi_module(&self) -> Vec<u8> {
        wasi_module(&[1], &[self.0.clone()])
    }
}

/// Create a `size`-byte buffer and keep its address at [`VA`].
fn create(body: &mut Body, size: i64) {
    body.i32(ARGS).i64(size).store(ARG_SIZE);
    body.messenger(BUFFER_CREATE, CALL_FAILED);
    body.i32(VA).i32(RESULT).load(RESULT_AUX).store(0);
}

/// `_start` creates a 4 KiB buffer (handle 0 of a fresh task), writes
/// `mine` in its first word, then calls `CLOCK` until the second word
/// holds `answer` (returning) or `ticks` pass (`exit(TIMED_OUT)`).
pub fn writer(mine: i64, answer: i64, ticks: i64) -> Vec<u8> {
    writer_body(mine, answer, ticks).module()
}

/// [`writer`] as a WASI program that makes native calls: its copy is in a
/// shared memory the host made (stage WA4a).
pub fn wasi_writer(mine: i64, answer: i64, ticks: i64) -> Vec<u8> {
    writer_body(mine, answer, ticks).wasi_module()
}

fn writer_body(mine: i64, answer: i64, ticks: i64) -> Body {
    let mut body = Body::default();
    create(&mut body, 4096);
    body.va().i64(mine).store(0);
    body.i32(DEADLINE)
        .call(CLOCK, &[])
        .i64(ticks)
        .op(&[0x7c])
        .store(0); // i64.add
    body.op(&[0x02, 0x40, 0x03, 0x40]); // block, loop
    body.va().load(8).i64(answer).op(&[0x51, 0x0d, 0x01]); // i64.eq, br_if 1
    body.call(CLOCK, &[]).word(DEADLINE).op(&[0x56]); // i64.gt_u
    body.exit_if(TIMED_OUT);
    body.op(&[0x0c, 0x00, 0x0b, 0x0b]); // br 0, end loop, end block
    body
}

/// `_start` maps buffer `handle`, checks its first word holds `expect`
/// (else `exit(WRONG_BYTES)`), writes `answer` in its second, and returns.
pub fn reader(handle: u64, expect: i64, answer: i64) -> Vec<u8> {
    let mut body = Body::default();
    body.i32(ARGS).i64(handle as i64).store(ARG_HANDLE);
    body.messenger(BUFFER_MAP, CALL_FAILED);
    body.i32(VA).i32(RESULT).load(RESULT_VALUE).store(0);
    body.va()
        .load(0)
        .i64(expect)
        .op(&[0x52])
        .exit_if(WRONG_BYTES);
    body.va().i64(answer).store(8);
    body.module()
}

/// `_start` creates and closes a `size`-byte buffer `rounds` times, writing
/// its first word each time after checking it reads 0 (a reused range is
/// filled from the new buffer: `exit(NOT_ZEROED)`), then checks its memory
/// grew by at most one 64 KiB page (`exit(GREW)`): a closed copy's range
/// is reused.
pub fn churn(rounds: i64, size: i64) -> Vec<u8> {
    let mut body = Body::default();
    body.i32(PAGES).op(&[0x3f, 0x00, 0xad]).store(0); // memory.size, i64.extend_i32_u
    body.i32(COUNT).i64(rounds).store(0);
    body.op(&[0x03, 0x40]); // loop
    create(&mut body, size);
    body.va().load(0).i64(0).op(&[0x52]).exit_if(NOT_ZEROED);
    body.va().i64(0x77).store(0);
    body.i32(ARGS)
        .i32(RESULT)
        .load(RESULT_VALUE)
        .store(ARG_HANDLE);
    body.messenger(BUFFER_CLOSE, CALL_FAILED);
    body.i32(COUNT).word(COUNT).i64(1).op(&[0x7d]).store(0); // i64.sub
    body.word(COUNT).i64(0).op(&[0x52, 0x0d, 0x00, 0x0b]); // i64.ne, br_if 0, end
    body.op(&[0x3f, 0x00, 0xad]).word(PAGES).op(&[0x7d]); // grown pages
    body.i64(1).op(&[0x56]).exit_if(GREW);
    body.module()
}

/// `_start` creates a `size`-byte buffer unless `size` is 0, writes its
/// first word, then calls `CLOCK` `calls` times and returns: the cost of a
/// call with and without a copy to keep exact.
pub fn caller(size: i64, calls: i64) -> Vec<u8> {
    let mut body = Body::default();
    if size > 0 {
        create(&mut body, size);
        body.va().i64(0x77).store(0);
    }
    body.i32(COUNT).i64(calls).store(0);
    body.op(&[0x03, 0x40]); // loop
    body.call(CLOCK, &[]).op(&[0x1a]); // drop
    body.i32(COUNT).word(COUNT).i64(1).op(&[0x7d]).store(0); // i64.sub
    body.word(COUNT).i64(0).op(&[0x52, 0x0d, 0x00, 0x0b]); // i64.ne, br_if 0, end
    body.module()
}

/// `_start` creates a 512 KiB buffer, writes `mine` in its first word and
/// `sentinel` at [`RESULT_IN_COPY`], then receives on an endpoint of its
/// own for `ticks` ticks (no one sends, so the call parks and times out),
/// its result block at [`RESULT_IN_COPY`] of the copy. It then checks the
/// kernel's result is there (else `exit(LOST_WRITE)`) and that the second
/// word holds `answer`, written by a reader while it was parked (else
/// `exit(WRONG_BYTES)`), and returns.
pub fn parker(mine: i64, sentinel: i64, answer: i64, ticks: i64) -> Vec<u8> {
    let mut body = Body::default();
    create(&mut body, PARKER_BYTES);
    body.va().i64(mine).store(0);
    body.va().i64(sentinel).store(RESULT_IN_COPY);
    body.messenger(CREATE_PAIR, CALL_FAILED);
    body.i32(ARGS)
        .i32(RESULT)
        .load(RESULT_VALUE)
        .store(ARG_HANDLE);
    body.i32(ARGS).i64(RECV_BUF.into()).store(ARG_BUF);
    body.i32(ARGS).i64(256).store(ARG_CAP);
    body.i32(ARGS)
        .call(CLOCK, &[])
        .i64(ticks)
        .op(&[0x7c]) // i64.add
        .store(ARG_DEADLINE);
    // syscall(MESSENGER, RECV, ARGS, va + RESULT_IN_COPY), its status
    // dropped (a timeout).
    body.i64(MESSENGER as i64).i64(RECV).i64(ARGS.into());
    body.word(VA).i64(RESULT_IN_COPY as i64).op(&[0x7c]);
    body.i64(0).i64(0).i64(0).op(&[0x10, 0x00, 0x1a]); // call 0, drop
    body.va()
        .load(RESULT_IN_COPY)
        .i64(sentinel)
        .op(&[0x51]) // i64.eq
        .exit_if(LOST_WRITE);
    body.va()
        .load(8)
        .i64(answer)
        .op(&[0x52])
        .exit_if(WRONG_BYTES);
    body.module()
}

/// Create a buffer of the size the code `size` pushes, its address at
/// [`VA`] and its handle at `handle`.
fn create_sized(body: &mut Body, size: impl FnOnce(&mut Body), handle: i32) {
    body.i32(ARGS);
    size(body);
    body.store(ARG_SIZE);
    body.messenger(BUFFER_CREATE, CALL_FAILED);
    body.i32(VA).i32(RESULT).load(RESULT_AUX).store(0);
    body.i32(handle).i32(RESULT).load(RESULT_VALUE).store(0);
}

/// Close the buffer whose handle is at `handle`.
fn close_at(body: &mut Body, handle: i32) {
    body.i32(ARGS).word(handle).store(ARG_HANDLE);
    body.messenger(BUFFER_CLOSE, CALL_FAILED);
}

/// Push `4096 * (1 + COUNT * step % modulo)`: page counts that go up and
/// down from round to round.
fn varied(step: i64, modulo: i64) -> impl FnOnce(&mut Body) {
    move |body: &mut Body| {
        body.word(COUNT).i64(step).op(&[0x7e]); // i64.mul
        body.i64(modulo).op(&[0x82]); // i64.rem_u
        body.i64(1).op(&[0x7c]).i64(4096).op(&[0x7e]); // + 1, * 4096
    }
}

/// `_start` creates two buffers of varying sizes (1 to 13 and 1 to 11
/// pages) and closes both, `rounds` times, checking each new copy reads
/// zero (`exit(NOT_ZEROED)`); then checks its heap break moved by at most
/// `limit` bytes (`exit(GREW)`): closed copies' ranges merge and are
/// reused, never left behind.
pub fn churn_varied(rounds: i64, limit: i64) -> Vec<u8> {
    let mut body = Body::default();
    body.i32(BREAK).call(SBRK, &[]).store(0);
    body.i32(COUNT).i64(rounds).store(0);
    body.op(&[0x03, 0x40]); // loop
    for (step, modulo, handle) in [(7, 13, FIRST), (5, 11, SECOND)] {
        create_sized(&mut body, varied(step, modulo), handle);
        body.va().load(0).i64(0).op(&[0x52]).exit_if(NOT_ZEROED);
        body.va().i64(0x77).store(0);
    }
    close_at(&mut body, FIRST);
    close_at(&mut body, SECOND);
    body.i32(COUNT).word(COUNT).i64(1).op(&[0x7d]).store(0); // i64.sub
    body.word(COUNT).i64(0).op(&[0x52, 0x0d, 0x00, 0x0b]); // i64.ne, br_if 0, end
    body.call(SBRK, &[]).word(BREAK).op(&[0x7d]); // grown bytes
    body.i64(limit).op(&[0x56]).exit_if(GREW);
    body.module()
}

/// `_start` creates 4 KiB buffers until one is refused (past `most`
/// creates: `exit(NEVER_REFUSED)`), then tries `more` creates, each to be
/// refused too, and checks no refused create moved its heap break
/// (`exit(GREW)`): a create's cheap refusals come before its copy's range.
pub fn refused(most: i64, more: i64) -> Vec<u8> {
    let mut body = Body::default();
    body.i32(COUNT).i64(0).store(0);
    body.i32(ARGS).i64(4096).store(ARG_SIZE);
    body.op(&[0x03, 0x40]); // loop
    body.i32(BREAK).call(SBRK, &[]).store(0);
    body.call(MESSENGER, &[BUFFER_CREATE, ARGS.into(), RESULT.into()]);
    body.op(&[0x50]); // i64.eqz: created
    body.op(&[0x04, 0x40]); // if
    body.i32(COUNT).word(COUNT).i64(1).op(&[0x7c]).store(0);
    body.word(COUNT)
        .i64(most)
        .op(&[0x56])
        .exit_if(NEVER_REFUSED);
    body.op(&[0x0c, 0x01, 0x0b, 0x0b]); // br 1 (the loop), end if, end loop
    body.call(SBRK, &[]).word(BREAK).op(&[0x52]).exit_if(GREW);
    for _ in 0..more {
        body.call(MESSENGER, &[BUFFER_CREATE, ARGS.into(), RESULT.into()]);
        body.op(&[0x50]).exit_if(NEVER_REFUSED);
        body.call(SBRK, &[]).word(BREAK).op(&[0x52]).exit_if(GREW);
    }
    body.module()
}

/// `_start` counts a word down from `free` with no call, creates a 4 KiB
/// buffer, so its task holds a copy, counts down from `spin` and returns: a
/// program the deadline timer may take, and then one it may not.
pub fn pinned_spinner(free: i64, spin: i64) -> Vec<u8> {
    let mut body = Body::default();
    count_down(&mut body, free);
    create(&mut body, 4096);
    count_down(&mut body, spin);
    body.module()
}

fn count_down(body: &mut Body, from: i64) {
    body.i32(COUNT).i64(from).store(0);
    body.op(&[0x03, 0x40]); // loop
    body.i32(COUNT).word(COUNT).i64(1).op(&[0x7d]).store(0); // i64.sub
    body.word(COUNT).i64(0).op(&[0x52, 0x0d, 0x00, 0x0b]); // i64.ne, br_if 0, end
}

/// `_start` creates a 4 KiB buffer, so its task holds a copy, then spins
/// for good with no call: a program that holds the CPU until the deadline
/// timer's overrun limit ends it. Native, or WASI (`wasi`): a copy in a
/// shared memory.
pub fn pinned_forever(wasi: bool) -> Vec<u8> {
    let mut body = Body::default();
    create(&mut body, 4096);
    body.op(&[0x03, 0x40, 0x0c, 0x00, 0x0b]); // loop, br 0, end
    if wasi {
        body.wasi_module()
    } else {
        body.module()
    }
}

/// `_start` creates a 4 KiB buffer, writes `mine` in its first word, calls
/// `CLOCK` until `ticks` pass, then writes `last` in its third word and
/// calls `exit(0)` at once: that last write must reach the buffer.
pub fn exiter(mine: i64, last: i64, ticks: i64) -> Vec<u8> {
    let mut body = Body::default();
    create(&mut body, 4096);
    body.va().i64(mine).store(0);
    body.i32(DEADLINE)
        .call(CLOCK, &[])
        .i64(ticks)
        .op(&[0x7c])
        .store(0); // i64.add
    body.op(&[0x03, 0x40]); // loop
    body.call(CLOCK, &[])
        .word(DEADLINE)
        .op(&[0x54, 0x0d, 0x00, 0x0b]); // i64.lt_u, br_if 0, end
    body.va().i64(last).store(16);
    body.exit(0);
    body.module()
}

/// `_start` grows its memory by a 64 KiB page itself (`memory.grow`), then
/// creates a 4 KiB buffer (`exit(CALL_FAILED)` when refused) and returns.
pub fn grown_then_create() -> Vec<u8> {
    let mut body = Body::default();
    body.i32(1).op(&[0x40, 0x00, 0x1a]); // memory.grow 1, drop
    create(&mut body, 4096);
    body.module()
}
