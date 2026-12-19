//! WASI program modules with threads (stage WA4b), assembled here as
//! `wasm32-wasip1-threads` links one: a shared memory imported as
//! `env.memory` (no data segments: every thread's instance would lay them
//! again), `wasi.thread-spawn`, `proc_exit`, `sched_yield` and the native
//! `lazyos.syscall` (Messenger's buffers), `_start` and
//! `wasi_thread_start` exported. Their waits are the instructions
//! themselves (`memory.atomic.wait32`, `wait64`, `notify`), which the
//! loader routes to the kernel (`wasmprog::waits`), as it does a real
//! program's.

use alloc::vec::Vec;

use super::wasm_modules::{sleb, uleb};

/// The imported functions, by index.
pub const SPAWN: u32 = 0;
pub const EXIT: u32 = 1;
pub const YIELD: u32 = 2;
pub const SYSCALL: u32 = 3;

/// Words of the program's memory the cases use (none is a data segment:
/// the memory starts zeroed).
pub const DONE: i32 = 1024;
pub const SUM: i32 = 1028;
pub const LOCK: i32 = 1032;
pub const COUNT: i32 = 1036;
pub const FIN: i32 = 1040;
pub const TURN: i32 = 1044;
pub const WORD: i32 = 1048;
pub const WIDE: i32 = 1056;
pub const STARTED: i32 = 1064;

/// A function body being written: instructions in WebAssembly's binary
/// form, a few at a time.
#[derive(Default)]
pub struct Asm(pub Vec<u8>);

impl Asm {
    pub fn op(&mut self, bytes: &[u8]) -> &mut Self {
        self.0.extend_from_slice(bytes);
        self
    }

    pub fn i32(&mut self, value: i32) -> &mut Self {
        self.0.push(0x41);
        sleb(i64::from(value), &mut self.0);
        self
    }

    pub fn i64(&mut self, value: i64) -> &mut Self {
        self.0.push(0x42);
        sleb(value, &mut self.0);
        self
    }

    pub fn get(&mut self, local: u8) -> &mut Self {
        self.op(&[0x20, local])
    }

    pub fn set(&mut self, local: u8) -> &mut Self {
        self.op(&[0x21, local])
    }

    pub fn tee(&mut self, local: u8) -> &mut Self {
        self.op(&[0x22, local])
    }

    pub fn call(&mut self, func: u32) -> &mut Self {
        self.0.push(0x10);
        uleb(u64::from(func), &mut self.0);
        self
    }

    /// `syscall(nr, args...)` (the words left out are 0), its `i64`
    /// result left on the stack.
    pub fn syscall(&mut self, nr: u64, args: &[i64]) -> &mut Self {
        self.i64(nr as i64);
        for index in 0..6 {
            self.i64(args.get(index).copied().unwrap_or(0));
        }
        self.call(SYSCALL)
    }

    /// `i64.load` of `addr`.
    pub fn load64(&mut self, addr: i32) -> &mut Self {
        self.i32(addr).op(&[0x29, 3, 0])
    }

    /// `i32.atomic.load` of `addr`.
    pub fn load(&mut self, addr: i32) -> &mut Self {
        self.i32(addr).op(&[0xfe, 0x10, 2, 0])
    }

    /// `i32.atomic.store` of what the stack holds to `addr` (the address
    /// must be pushed first: use [`Asm::store_with`]).
    pub fn store_with(&mut self, addr: i32, value: impl FnOnce(&mut Self)) -> &mut Self {
        self.i32(addr);
        value(self);
        self.op(&[0xfe, 0x17, 2, 0])
    }

    /// `i32.atomic.rmw.add` of `value` to `addr`, its old value dropped.
    pub fn add(&mut self, addr: i32, value: impl FnOnce(&mut Self)) -> &mut Self {
        self.i32(addr);
        value(self);
        self.op(&[0xfe, 0x1e, 2, 0, 0x1a])
    }

    /// `memory.atomic.wait32` at offset `offset`: `[addr, expected, timeout]`.
    pub fn wait32(&mut self, offset: u8) -> &mut Self {
        self.op(&[0xfe, 0x01, 2, offset])
    }

    /// `memory.atomic.notify` of `count` threads on `addr`, the count
    /// woken dropped.
    pub fn notify(&mut self, addr: i32, count: i32) -> &mut Self {
        self.i32(addr).i32(count).op(&[0xfe, 0x00, 2, 0, 0x1a])
    }

    /// End the program with `code` when the `i32` on the stack is nonzero.
    pub fn exit_if(&mut self, code: i32) -> &mut Self {
        self.op(&[0x04, 0x40]).i32(code).call(EXIT).op(&[0x0b])
    }

    /// Wait until the word at `addr` equals what `want` pushes, waiting in
    /// the kernel on every other value: `local` is a scratch `i32`.
    pub fn wait_for(&mut self, addr: i32, local: u8, want: impl Fn(&mut Self)) -> &mut Self {
        self.op(&[0x02, 0x40, 0x03, 0x40]);
        self.load(addr).tee(local);
        want(self);
        self.op(&[0x46, 0x0d, 1]); // i32.eq; br_if out
        self.i32(addr)
            .get(local)
            .i64(-1)
            .wait32(0)
            .op(&[0x1a, 0x0c, 0]);
        self.op(&[0x0b, 0x0b])
    }

    /// Lock the word at `addr`: compare-and-swap 0 to 1, waiting while it
    /// is 1.
    pub fn lock(&mut self, addr: i32) -> &mut Self {
        self.op(&[0x02, 0x40, 0x03, 0x40]);
        self.i32(addr).i32(0).i32(1).op(&[0xfe, 0x48, 2, 0]); // cmpxchg
        self.op(&[0x45, 0x0d, 1]); // i32.eqz; br_if out: it was 0
        self.i32(addr).i32(1).i64(-1).wait32(0).op(&[0x1a, 0x0c, 0]);
        self.op(&[0x0b, 0x0b])
    }

    /// Unlock the word at `addr` and wake one waiter.
    pub fn unlock(&mut self, addr: i32) -> &mut Self {
        self.store_with(addr, |a| {
            a.i32(0);
        });
        self.notify(addr, 1)
    }

    /// `for local in 0..count { body }`.
    pub fn repeat(&mut self, local: u8, count: i32, body: impl FnOnce(&mut Self)) -> &mut Self {
        self.i32(0).set(local).op(&[0x03, 0x40]);
        body(self);
        self.get(local).i32(1).op(&[0x6a]).tee(local).i32(count);
        self.op(&[0x48, 0x0d, 0, 0x0b]) // i32.lt_s; br_if loop; end
    }

    /// Spawn a thread with start argument `arg`; the program ends with
    /// `code` when it was refused.
    pub fn spawn(&mut self, arg: impl FnOnce(&mut Self), code: i32) -> &mut Self {
        arg(self);
        self.call(SPAWN).i32(1).op(&[0x48]).exit_if(code)
    }
}

/// The module whose `_start` is `start` and whose `wasi_thread_start(tid,
/// arg)` is `thread` (each with four scratch `i32` locals after its
/// parameters, and its final `end` added here), on a memory of 17 to 32
/// pages.
pub fn module(start: &Asm, thread: &Asm) -> Vec<u8> {
    module_sized(start, thread, 17, 32)
}

/// [`module`] on a memory of `min` to `max` pages.
pub fn module_sized(start: &Asm, thread: &Asm, min: u32, max: u32) -> Vec<u8> {
    let mut out = b"\0asm\x01\0\0\0".to_vec();
    // Types: 0 `(i32) -> i32`, 1 `(i32) -> ()`, 2 `() -> i32`, 3 `() -> ()`,
    // 4 `(i32, i32) -> ()`, 5 `(i64 x 7) -> i64`.
    let types: &[u8] = &[
        6, 0x60, 1, 0x7f, 1, 0x7f, 0x60, 1, 0x7f, 0, 0x60, 0, 1, 0x7f, 0x60, 0, 0, 0x60, 2, 0x7f,
        0x7f, 0, 0x60, 7, 0x7e, 0x7e, 0x7e, 0x7e, 0x7e, 0x7e, 0x7e, 1, 0x7e,
    ];
    section(1, types, &mut out);
    let mut imports = Vec::from([5u8]);
    for (module, name, ty) in [
        ("wasi", "thread-spawn", 0u8),
        ("wasi_snapshot_preview1", "proc_exit", 1),
        ("wasi_snapshot_preview1", "sched_yield", 2),
        ("lazyos", "syscall", 5),
    ] {
        text(module, &mut imports);
        text(name, &mut imports);
        imports.extend_from_slice(&[0x00, ty]);
    }
    text("env", &mut imports);
    text("memory", &mut imports);
    imports.extend_from_slice(&[0x02, 0x03]);
    uleb(u64::from(min), &mut imports);
    uleb(u64::from(max), &mut imports);
    section(2, &imports, &mut out);
    section(3, &[2, 3, 4], &mut out);
    let mut exports = Vec::from([3u8]);
    text("memory", &mut exports);
    exports.extend_from_slice(&[0x02, 0x00]);
    text("_start", &mut exports);
    exports.extend_from_slice(&[0x00, 4]);
    text("wasi_thread_start", &mut exports);
    exports.extend_from_slice(&[0x00, 5]);
    section(7, &exports, &mut out);
    let mut code = Vec::from([2u8]);
    for body in [start, thread] {
        let mut whole = Vec::from([1u8, 4, 0x7f]);
        whole.extend_from_slice(&body.0);
        whole.push(0x0b);
        uleb(whole.len() as u64, &mut code);
        code.extend_from_slice(&whole);
    }
    section(10, &code, &mut out);
    out
}

fn section(id: u8, body: &[u8], out: &mut Vec<u8>) {
    out.push(id);
    uleb(body.len() as u64, out);
    out.extend_from_slice(body);
}

fn text(value: &str, out: &mut Vec<u8>) {
    uleb(value.len() as u64, out);
    out.extend_from_slice(value.as_bytes());
}
