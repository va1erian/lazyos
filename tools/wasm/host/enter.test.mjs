// Self-test of a program's way into the kernel (enter.mjs):
// `node --test tools/wasm/host/enter.test.mjs` (a step of wasm.yml).

import { test } from "node:test";
import assert from "node:assert/strict";
import { enterKernel } from "./enter.mjs";
import { Leave } from "./turn.mjs";

const at = { user: 0, state: 64, takenAt: 512, turn: 1024, generation: 1536 };
const SLOT = 3;
const GEN = 7;
const tag = (generation, low) => (BigInt(generation) << 32n) | BigInt(low);

/** A kernel memory with slot 3 at generation 7, holding nothing. */
function memory() {
  const buffer = new SharedArrayBuffer(4096);
  const big = new BigInt64Array(buffer);
  const words = new Int32Array(buffer);
  words[at.generation / 4 + SLOT] = GEN;
  return { big, words };
}

test("a program that still holds the CPU enters at once", () => {
  const { big, words } = memory();
  big[0] = tag(GEN, SLOT + 1);
  enterKernel(big, words, at, SLOT, GEN);
  assert.equal(big[0], 0n);
});

test("a taken program waits for the turn of the frame it was taken at", () => {
  const { big, words } = memory();
  big[0] = tag(GEN, 9); // another program in its code
  big[at.state / 8 + SLOT] = tag(GEN, 1);
  words[at.takenAt / 4 + SLOT] = 0x5000;
  words[at.turn / 4 + SLOT] = 0x5000; // the scheduler picked it
  enterKernel(big, words, at, SLOT, GEN);
  assert.equal(big[at.state / 8 + SLOT], tag(GEN, 2));
  assert.equal(words[at.turn / 4 + SLOT], 0);
  assert.equal(big[0], tag(GEN, 9));
});

test("a program reaped after it was taken never enters", () => {
  const { big, words } = memory();
  big[0] = tag(GEN, 9);
  // `forget` cleared its state and the slot moved on.
  words[at.generation / 4 + SLOT] = GEN + 1;
  assert.throws(() => enterKernel(big, words, at, SLOT, GEN), Leave);
});

test("a program reaped once it noticed leaves its wait", () => {
  const { big, words } = memory();
  big[0] = tag(GEN, 9);
  big[at.state / 8 + SLOT] = tag(GEN, 1);
  words[at.takenAt / 4 + SLOT] = 0x5000;
  words[at.generation / 4 + SLOT] = GEN + 1;
  assert.throws(() => enterKernel(big, words, at, SLOT, GEN), Leave);
});

test("an older generation's tag is not this Worker's", () => {
  const { big, words } = memory();
  // The slot's new task holds the CPU in its code; this Worker's task is
  // the slot's previous one, and gone.
  big[0] = tag(GEN + 1, SLOT + 1);
  words[at.generation / 4 + SLOT] = GEN + 1;
  assert.throws(() => enterKernel(big, words, at, SLOT, GEN), Leave);
  assert.equal(big[0], tag(GEN + 1, SLOT + 1));
});
