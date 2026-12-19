// Self-test of the program side's import binding (program.mjs
// `wasiExport`, `bindImports`, stage WA4a) and of what WA4b added: the
// routed waits' exports, a thread's shared program, and copies appended
// at the end of a memory the program grows itself:
// `node --test tools/wasm/host/program.test.mjs` (a step of wasm.yml).

import { test } from "node:test";
import assert from "node:assert/strict";
import { bindImports, gateWith, programImports, wasiExport } from "./program.mjs";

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
  // The waits and the grow the loader routed (WA4b), and nothing else of
  // `lazyos`.
  assert.equal(wasiExport("lazyos", "atomic_wait32"), "lazyos_atomic_wait32");
  assert.equal(wasiExport("lazyos", "atomic_wait64"), "lazyos_atomic_wait64");
  assert.equal(wasiExport("lazyos", "atomic_notify"), "lazyos_atomic_notify");
  assert.equal(wasiExport("lazyos", "memory_grow"), "lazyos_memory_grow");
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

/** A native program's bytes: a memory and an empty `_start`, exported. */
function programBytes() {
  const name = (text) => [text.length, ...new TextEncoder().encode(text)];
  const section = (id, body) => [id, body.length, ...body];
  return new Uint8Array([
    ...[0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00],
    ...section(1, [0x01, 0x60, 0x00, 0x00]),
    ...section(3, [0x01, 0x00]),
    ...section(5, [0x01, 0x00, 0x01]),
    ...section(7, [0x02, ...name("memory"), 0x02, 0x00, ...name("_start"), 0x00, 0x00]),
    ...section(10, [0x01, 0x02, 0x00, 0x0b]),
  ]);
}

/** The program side with `bytes` loaded from its kernel's memory. */
function loaded(bytes, share) {
  const kernel = new WebAssembly.Memory({ initial: 1 });
  new Uint8Array(kernel.buffer).set(bytes, 64);
  const side = programImports(kernel, () => ({ exports: {} }), () => {}, () => {}, share);
  assert.equal(side.imports.load_program(64, bytes.length, 0, 1, 1), 0);
  return side;
}

test("the module compiles when it starts, and its threads get that compiled module", () => {
  const shared = [];
  const { imports } = loaded(programBytes(), (...args) => shared.push(args));
  // Loaded, not compiled: nothing to share yet.
  imports.share_program(3);
  assert.equal(shared.length, 0);
  assert.equal(imports.start_program(), 0);
  imports.share_program(3);
  assert.equal(shared.length, 1);
  assert.ok(shared[0][1] instanceof WebAssembly.Module);
  imports.drop_program();
  imports.share_program(3);
  assert.equal(shared.length, 1, "a dropped program is shared with no thread");
});

test("a module that does not compile is refused when it starts", () => {
  const bytes = programBytes();
  bytes[bytes.length - 1] = 0xff; // no `end`: the code does not validate
  const { imports } = loaded(bytes);
  assert.equal(imports.start_program(), 1);
  assert.equal(imports.start_thread_program(1, 0), 1);
});
