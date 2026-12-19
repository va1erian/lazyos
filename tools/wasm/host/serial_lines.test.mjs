// `node --test tools/wasm/host/serial_lines.test.mjs`

import test from "node:test";
import assert from "node:assert/strict";
import { SerialLines } from "./serial_lines.mjs";

test("finished lines come once, the growing one waits", () => {
  const lines = new SerialLines(10, 100);
  assert.deepEqual(lines.take("a\nb\nc\n\n"), ["a", "b"]);
  assert.deepEqual(lines.take("a\nb\nc\nd\n"), ["c"]);
  assert.deepEqual(lines.take("a\nb\nc\nd\n"), []);
});

test("a wrapped line is one line, and waits until it ends", () => {
  const lines = new SerialLines(4, 100);
  assert.deepEqual(lines.take("abcd\nef\n"), []);
  assert.deepEqual(lines.take("abcd\nef\nx\n"), ["abcdef"]);
  assert.deepEqual(lines.take("abcd\nef\nx\nwxyz\n1234\n"), ["x"]);
  assert.deepEqual(lines.take("abcd\nef\nx\nwxyz\n1234\n5\ny\n"), ["wxyz12345"]);
});

test("blank rows are skipped", () => {
  const lines = new SerialLines(10, 100);
  assert.deepEqual(lines.take("a\n\nb\nc"), ["a", "b"]);
});

test("a full or shrunk terminal is an error, not missed lines", () => {
  assert.throws(() => new SerialLines(10, 3).take("a\nb\nc"), /full/);
  const lines = new SerialLines(10, 100);
  lines.take("a\nb\nc\nd");
  assert.throws(() => lines.take("a"), /lost/);
});
