// Self-test of the program side's import binding (program.mjs
// `wasiExport`, `bindImports`, stage WA4a):
// `node --test tools/wasm/host/program.test.mjs` (a step of wasm.yml).

import { test } from "node:test";
import assert from "node:assert/strict";
import { bindImports, gateWith, wasiExport } from "./program.mjs";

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

/** A module whose `run` calls its one import `m.f` inside a `catch_all`
 * (`legacy`: `try`/`catch_all`, else `try_table`): 0 when the call
 * returned, 1 when it caught what the call threw. Hand-assembled, as a
 * hostile program would be. */
function catching(legacy) {
  const section = (id, body) => [id, body.length, ...body];
  const name = (text) => [text.length, ...new TextEncoder().encode(text)];
  const body = legacy
    ? [0x06, 0x7f, 0x10, 0x00, 0x41, 0x00, 0x19, 0x41, 0x01, 0x0b, 0x0b]
    : [0x02, 0x40, 0x1f, 0x40, 0x01, 0x02, 0x00, 0x10, 0x00, 0x41, 0x00, 0x0f, 0x0b, 0x0b, 0x41, 0x01, 0x0b];
  const code = [body.length + 1, 0x00, ...body];
  const bytes = [
    ...[0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00],
    ...section(1, [0x02, 0x60, 0x00, 0x00, 0x60, 0x00, 0x01, 0x7f]),
    ...section(2, [0x01, ...name("m"), ...name("f"), 0x00, 0x00]),
    ...section(3, [0x01, 0x01]),
    ...section(7, [0x01, ...name("run"), 0x00, 0x01]),
    ...section(10, [0x01, ...code]),
  ];
  return new WebAssembly.Module(new Uint8Array(bytes));
}

/** The forms this engine compiles: `try_table` (exnref) is on by default
 * from V8 13 (Node 24) and behind a flag before it, where only the legacy
 * form is tested. A program can only use what the engine compiles. */
const FORMS = [true];
try {
  catching(false);
  FORMS.push(false);
} catch {
  console.log("# try_table is not compiled by this engine: its cases are skipped");
}

/** An engine's own trap (`unreachable`), as a kernel that trapped raises
 * it: `trap()` throws it. */
const { trap } = new WebAssembly.Instance(
  new WebAssembly.Module(
    new Uint8Array([
      ...[0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00],
      ...[0x01, 0x04, 0x01, 0x60, 0x00, 0x00],
      ...[0x03, 0x02, 0x01, 0x00],
      ...[0x07, 0x08, 0x01, 0x04, 0x74, 0x72, 0x61, 0x70, 0x00, 0x00],
      ...[0x0a, 0x05, 0x01, 0x03, 0x00, 0x00, 0x0b],
    ]),
  ),
).exports;

/** Run `catching(legacy)` with its import gated around `kernel`: what
 * `run` returned or threw, what the gate saw thrown, and its marks. */
function throughGate(legacy, kernel) {
  const seen = [];
  const marks = [];
  const gated = gateWith(() => {}, (on) => marks.push(on), (error) => seen.push(error));
  const instance = new WebAssembly.Instance(catching(legacy), { m: { f: gated(kernel) } });
  let outcome;
  try {
    outcome = instance.exports.run();
  } catch (error) {
    outcome = error;
  }
  return { outcome, seen, marks };
}

for (const legacy of FORMS) {
  const form = legacy ? "try/catch_all" : "try_table";
  for (const [what, thrown] of [
    ["a TypeError", () => new TypeError("a host import failed under the kernel")],
    ["a RangeError JavaScript threw", () => new RangeError("offset is out of bounds")],
  ]) {
    test(`a program's ${form} never catches ${what} from mid-call`, () => {
      const error = thrown();
      const { outcome, seen, marks } = throughGate(legacy, () => {
        throw error;
      });
      assert.ok(outcome instanceof WebAssembly.RuntimeError, `the program went on: ${outcome}`);
      assert.deepEqual(seen, [error], "the gate kept what was thrown, for the report");
      assert.deepEqual(marks, [true], "still in the call when it stopped");
    });
  }

  test(`a kernel trap under a program's ${form} goes through it`, () => {
    const { outcome, seen } = throughGate(legacy, trap);
    assert.ok(outcome instanceof WebAssembly.RuntimeError);
    assert.equal(seen.length, 1);
  });

  test(`a call that returns under a program's ${form} leaves the gate`, () => {
    const { outcome, seen, marks } = throughGate(legacy, () => {});
    assert.equal(outcome, 0);
    assert.equal(seen.length, 0);
    assert.deepEqual(marks, [true, false]);
  });
}

test("without the gate, the same program catches a JavaScript error and goes on", () => {
  // What the gate is for: the module does catch what JavaScript throws.
  for (const legacy of FORMS) {
    const instance = new WebAssembly.Instance(catching(legacy), {
      m: {
        f: () => {
          throw new RangeError("x");
        },
      },
    });
    assert.equal(instance.exports.run(), 1);
  }
});
