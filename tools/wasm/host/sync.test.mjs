// Self-test of the buffer copy sync (program.mjs `syncPages`), and of what
// program.mjs reads as a program's trap (`trapped`):
// `node --test tools/wasm/host/sync.test.mjs` (a step of wasm.yml).

import { test } from "node:test";
import assert from "node:assert/strict";
import { syncPages, trapped } from "./program.mjs";

const PAGE = 4096;

/** A kernel memory with two frames, at 2 and 5 pages (listed at byte 0 as
 * addresses less `offset`), and a two-page copy. */
function setup(offset) {
  const kernel = new SharedArrayBuffer(8 * PAGE);
  const list = new BigUint64Array(kernel, 0, 2);
  list[0] = BigInt(2 * PAGE) - offset;
  list[1] = BigInt(5 * PAGE) - offset;
  const copy = new Int32Array(new ArrayBuffer(2 * PAGE));
  const frame = (index) => new Int32Array(kernel, (index ? 5 : 2) * PAGE, PAGE / 4);
  return { kernel, copy, frame };
}

test("a push copies only what differs and says so", () => {
  const { kernel, copy, frame } = setup(0n);
  assert.equal(syncPages(copy, kernel, 0, 2, 0n, true), 0);
  copy[PAGE / 4 + 9] = 42;
  assert.equal(syncPages(copy, kernel, 0, 2, 0n, true), 1);
  assert.equal(frame(1)[9], 42);
  assert.equal(frame(0)[9], 0);
  assert.equal(syncPages(copy, kernel, 0, 2, 0n, true), 0);
});

test("a pull fills every page from its frame", () => {
  const { kernel, copy, frame } = setup(0n);
  frame(0)[0] = 7;
  frame(1)[PAGE / 4 - 1] = 8;
  copy[3] = 99;
  assert.equal(syncPages(copy, kernel, 0, 2, 0n, false), 0);
  assert.equal(copy[0], 7);
  assert.equal(copy[3], 0);
  assert.equal(copy[2 * (PAGE / 4) - 1], 8);
});

test("the offset may wrap, as the kernel's u64 comes back signed", () => {
  // Frames listed 16 pages above their views: the offset is -16 pages.
  const offset = BigInt.asIntN(64, -BigInt(16 * PAGE));
  const { kernel, copy, frame } = setup(offset);
  copy[1] = 5;
  assert.equal(syncPages(copy, kernel, 0, 2, offset, true), 1);
  assert.equal(frame(0)[1], 5);
});

test("a trap is any engine's: V8's RangeError, Firefox's InternalError", () => {
  assert.ok(trapped(new WebAssembly.RuntimeError("unreachable")));
  assert.ok(trapped(new RangeError("Maximum call stack size exceeded")));
  // SpiderMonkey's class, as Firefox throws it for a stack overflow.
  const recursion = new Error("too much recursion");
  recursion.name = "InternalError";
  assert.ok(trapped(recursion));
  assert.ok(!trapped(new TypeError("x is not a function")));
  assert.ok(!trapped(new Error("plain")));
  assert.ok(!trapped({ name: "InternalError" }));
});
