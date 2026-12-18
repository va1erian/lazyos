// Self-test of the program side's import binding (program.mjs
// `wasiExport`, `bindImports`, stage WA4a):
// `node --test tools/wasm/host/program.test.mjs` (a step of wasm.yml).

import { test } from "node:test";
import assert from "node:assert/strict";
import { bindImports, wasiExport } from "./program.mjs";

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
