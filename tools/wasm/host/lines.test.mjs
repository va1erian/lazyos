// Self-test of the driver's line match (`lines.mjs`):
// `node --test tools/wasm/host/lines.test.mjs` (a step of wasm.yml).

import { test } from "node:test";
import assert from "node:assert/strict";
import { holds } from "./lines.mjs";

test("a value is found whole, before a space or the line's end", () => {
  const line = "INPUTD:POINTER x=600 y=200 buttons=0x1 wheel=0,0";
  assert.ok(holds(line, "INPUTD:POINTER x=600 y=200 buttons=0x1"));
  assert.ok(holds("XUID:UP:PASS", "XUID:UP:PASS"));
  assert.ok(holds("INPUTD:TEXT u+62\r", "INPUTD:TEXT u+62"));
});

test("a value is not found inside a longer one", () => {
  assert.ok(!holds("INPUTD:POINTER x=600 y=200 buttons=0x10 wheel=0,0", "buttons=0x1"));
  assert.ok(!holds("INPUTD:TEXT u+621", "INPUTD:TEXT u+62"));
});

test("a later whole occurrence counts after a partial one", () => {
  assert.ok(holds("a=0x10 a=0x1", "a=0x1"));
});
