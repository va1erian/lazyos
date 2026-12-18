//! Program modules for the shared-buffer cases on WebAssembly (stage WA2c):
//! a writer that creates a buffer and waits for a reader's answer in it, a
//! reader that maps a buffer it was given, and a churn of creates and
//! closes. Each keeps its words at fixed offsets of its memory (below its
//! 17 initial pages, which nothing else uses), so no locals are needed.

use alloc::vec::Vec;

use super::wasm_modules::{module, sleb, uleb, CLOCK, EXIT};

/// The Messenger syscall and its buffer ops (`lazyos_sys::msg::op`).
const MESSENGER: u64 = 5;
const BUFFER_CREATE: i64 = 22;
const BUFFER_MAP: i64 = 23;
const BUFFER_CLOSE: i64 = 24;

/// Where the modules keep their words.
const ARGS: i32 = 0x1000;
const RESULT: i32 = 0x2000;
const VA: i32 = 0x3000;
const DEADLINE: i32 = 0x3008;
const PAGES: i32 = 0x3010;
const COUNT: i32 = 0x3018;
/// Fields of `MsgArgs` and `MsgResult` (`lazyos_sys::msg::abi`).
const ARG_HANDLE: u64 = 0;
const ARG_SIZE: u64 = 24;
const RESULT_VALUE: u64 = 8;
const RESULT_AUX: u64 = 16;

/// Exit statuses the modules give when a check fails.
pub const CALL_FAILED: u64 = 2;
pub const TIMED_OUT: u64 = 3;
pub const WRONG_BYTES: u64 = 4;
pub const GREW: u64 = 6;
pub const NOT_ZEROED: u64 = 7;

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
    body.module()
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
