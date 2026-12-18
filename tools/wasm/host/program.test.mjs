// Self-test of the program side's import binding (program.mjs
// `wasiExport`, `bindImports`, stage WA4a) and of what WA4b added: the
// routed waits' exports, a thread's shared program, and copies appended
// at the end of a memory the program grows itself:
// `node --test tools/wasm/host/program.test.mjs` (a step of wasm.yml).

import { test } from "node:test";
import assert from "node:assert/strict";
import { bindImports, programImports, wasiExport } from "./program.mjs";

/** A module importing `imports` (`[module, name, kind]`, functions of
 * type `() -> ()`, a shared memory 1..2 pages) and nothing else. */
function moduleOf(imports) {
  const bytes = [0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];
  const section = (id, body) => bytes.push(id, body.length, ...body);
  const name = (text) => [text.length, ...new TextEncoder().encode(text)];
  section(1, [0x01, 0x60, 0x00, 0x00]);
  const body = [imports.length];
  for (const [from, field, kind] of imports) {
    body.push(...name(from), ...name(field));
    body.push(...(kind === "memory" ? [0x02, 0x03, 0x01, 0x02] : [0x00, 0x00]));
  }
  section(2, body);
  return new WebAssembly.Module(new Uint8Array(bytes));
}

/** Kernel exports by name, each recording that it was entered. */
function kernelExports(names, entered) {
  return Object.fromEntries(names.map((name) => [name, () => entered.push(name)]));
}

test("a WASI import names its kernel export", () => {
  assert.equal(wasiExport("wasi_snapshot_preview1", "fd_write"), "wasi_fd_write");
  assert.equal(wasiExport("wasi", "thread-spawn"), "wasi_thread_spawn");
  assert.equal(wasiExport("wasi", "other"), null);
  assert.equal(wasiExport("env", "fd_write"), null);
  // The waits the loader routed (WA4b), and nothing else of `lazyos`.
  assert.equal(wasiExport("lazyos", "atomic_wait32"), "lazyos_atomic_wait32");
  assert.equal(wasiExport("lazyos", "atomic_wait64"), "lazyos_atomic_wait64");
  assert.equal(wasiExport("lazyos", "atomic_notify"), "lazyos_atomic_notify");
  assert.equal(wasiExport("lazyos", "atomic_other"), null);
});

test("every import is bound to its export, gated, and the memory shared", () => {
  const module = moduleOf([
    ["env", "memory", "memory"],
    ["wasi_snapshot_preview1", "fd_write", "function"],
    ["wasi", "thread-spawn", "function"],
    ["lazyos", "syscall", "function"],
  ]);
  const entered = [];
  const gates = [];
  const shared = new WebAssembly.Memory({ initial: 1, maximum: 2, shared: true });
  const exports = kernelExports(["wasi_fd_write", "wasi_thread_spawn", "syscall"], entered);
  const gated = (fn) => (...args) => {
    gates.push("enter");
    return fn(...args);
  };
  const imports = bindImports(module, exports, shared, gated);
  assert.equal(imports.env.memory, shared);
  imports.wasi_snapshot_preview1.fd_write();
  imports.wasi["thread-spawn"]();
  imports.lazyos.syscall();
  assert.deepEqual(entered, ["wasi_fd_write", "wasi_thread_spawn", "syscall"]);
  assert.deepEqual(gates, ["enter", "enter", "enter"]);
  new WebAssembly.Instance(module, imports);
});

test("an import the kernel does not serve is left out, so nothing links", () => {
  const module = moduleOf([
    ["env", "memory", "memory"],
    ["wasi_snapshot_preview1", "fd_mystery", "function"],
    ["env", "abort", "function"],
  ]);
  const shared = new WebAssembly.Memory({ initial: 1, maximum: 2, shared: true });
  const imports = bindImports(module, kernelExports(["wasi_fd_write"], []), shared, (fn) => fn);
  assert.equal(imports.wasi_snapshot_preview1, undefined);
  assert.equal(imports.env.abort, undefined);
  // A missing module object is a `TypeError`, a missing field a
  // `LinkError`: `start_program` takes both as a refusal.
  const refused = (error) => error instanceof WebAssembly.LinkError || error instanceof TypeError;
  assert.throws(() => new WebAssembly.Instance(module, imports), refused);
});

test("a native module gets no memory from the host", () => {
  const module = moduleOf([["lazyos", "syscall", "function"]]);
  const imports = bindImports(module, kernelExports(["syscall"], []), null, (fn) => fn);
  assert.equal(imports.env, undefined);
  assert.equal(typeof imports.lazyos.syscall, "function");
});

/** The program side of a Worker with no kernel behind it, sharing through
 * `share`. */
function programSide(share = () => {}) {
  const kernel = new WebAssembly.Memory({ initial: 1 });
  return programImports(kernel, () => ({ exports: {} }), () => {}, () => {}, share);
}

const NONE = 0xffff_ffff_ffff_ffffn;

test("a copy goes at the end of a memory the program grows itself", () => {
  const { imports, adopt } = programSide();
  const own = new WebAssembly.Memory({ initial: 2, maximum: 5, shared: true });
  adopt(moduleOf([]), own);
  own.grow(1); // the program's own `memory.grow`
  assert.equal(imports.user_append(65536n), 3n * 65536n);
  assert.equal(own.buffer.byteLength, 4 * 65536);
  // Whole pages only, never nothing, never past the maximum.
  assert.equal(imports.user_append(4096n), NONE);
  assert.equal(imports.user_append(0n), NONE);
  assert.equal(imports.user_append(2n * 65536n), NONE);
  assert.equal(imports.user_append(65536n), 4n * 65536n);
  assert.equal(imports.user_append(65536n), NONE);
  // No break moves over bytes the program or the kernel appended.
  assert.equal(imports.user_grow(6n * 65536n), 1);
});

test("a thread's Worker gets its creator's program and memory", () => {
  const shared = [];
  const { imports, adopt } = programSide((...args) => shared.push(args));
  // Nothing loaded: nothing to share.
  imports.share_program(7);
  assert.equal(shared.length, 0);
  const module = moduleOf([]);
  const own = new WebAssembly.Memory({ initial: 1, maximum: 2, shared: true });
  adopt(module, own);
  imports.share_program(7);
  assert.deepEqual(shared, [[7, module, own]]);
  assert.equal(imports.user_bytes(), 65536n);
});
