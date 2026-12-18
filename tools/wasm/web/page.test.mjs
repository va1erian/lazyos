// The page's pure parts (stage WA3): the damage map and the pixel swizzle
// (`screen.mjs`), the ring and the PS/2 encoding (`input.mjs`), and the
// driver's keys (`../host/keys.mjs`). `node --test tools/wasm/web/page.test.mjs`.

import assert from "node:assert/strict";
import { test } from "node:test";
import { keyFor } from "../host/keys.mjs";
import { Input, keyBytes, Keys, packet, pointerRecord, record, Ring, SCANCODES } from "./input.mjs";
import { bgrxToRgba, keep, takeRuns } from "./screen.mjs";

test("a B, G, R, x pixel becomes an opaque R, G, B, A one", () => {
  const from = new Uint32Array([0x00112233, 0xff445566, 0x12000000]);
  const to = new Uint32Array(3);
  bgrxToRgba(from, to, 3);
  // Little-endian words: bytes B=0x33, G=0x22, R=0x11 become R, G, B, 0xff.
  assert.deepEqual([...new Uint8Array(to.buffer, 0, 4)], [0x11, 0x22, 0x33, 0xff]);
  assert.deepEqual([...new Uint8Array(to.buffer, 4, 4)], [0x44, 0x55, 0x66, 0xff]);
  // Whatever the kernel left in the x byte, the pixel is opaque black.
  assert.deepEqual([...new Uint8Array(to.buffer, 8, 4)], [0, 0, 0, 0xff]);
});

/** A memory with a damage map of `count` words at word 4, pending at 2. */
function map(count) {
  return { words: new Int32Array(4 + count), dirty: 4, pending: 2, count };
}

test("marked rows come back as runs, and the map is left clear", () => {
  const m = map(3);
  m.words[m.pending] = 1;
  m.words[m.dirty] = 0b1110_0001 | (1 << 31);
  m.words[m.dirty + 1] = 0b1;
  m.words[m.dirty + 2] = 1 << 5;
  const runs = takeRuns(m.words, m.dirty, m.count, m.pending, 96);
  assert.deepEqual(runs, [[0, 1], [5, 8], [31, 33], [69, 70]]);
  assert.equal(m.words[m.pending], 0);
  assert.deepEqual([...m.words.slice(m.dirty)], [0, 0, 0]);
});

test("a run to the last row ends there, and rows past the screen are not drawn", () => {
  const m = map(2);
  m.words[m.dirty + 1] = -1;
  assert.deepEqual(takeRuns(m.words, m.dirty, m.count, m.pending, 40), [[32, 40]]);
  m.words[m.dirty] = 1 << 31;
  assert.deepEqual(takeRuns(m.words, m.dirty, m.count, m.pending, 64), [[31, 32]]);
});

test("an empty map takes no runs", () => {
  const m = map(24);
  assert.deepEqual(takeRuns(m.words, m.dirty, m.count, m.pending, 768), []);
});

test("random maps: the runs cover exactly the marked rows", () => {
  let seed = 7;
  const next = () => (seed = (seed * 1103515245 + 12345) >>> 0);
  for (let round = 0; round < 2000; round++) {
    const m = map(24);
    const marked = new Set();
    for (let mark = next() % 40; mark > 0; mark--) {
      const row = next() % 768;
      marked.add(row);
      m.words[m.dirty + (row >> 5)] |= 1 << (row & 31);
    }
    const runs = takeRuns(m.words, m.dirty, m.count, m.pending, 768);
    const covered = new Set();
    let last = -1;
    for (const [first, end] of runs) {
      assert.ok(first > last && first < end, `runs in order and apart: ${runs}`);
      for (let row = first; row < end; row++) covered.add(row);
      last = end;
    }
    assert.deepEqual([...covered].sort((a, b) => a - b), [...marked].sort((a, b) => a - b));
  }
});

test("keep holds the last 512 samples", () => {
  const list = [];
  for (let i = 0; i < 600; i++) keep(list, i);
  assert.equal(list.length, 512);
  assert.equal(list[0], 88);
});

test("keys: make and break codes, the extended prefix, nothing for unknown keys", () => {
  assert.deepEqual(keyBytes("KeyA", true), [0x1e]);
  assert.deepEqual(keyBytes("KeyA", false), [0x9e]);
  assert.deepEqual(keyBytes("ArrowUp", true), [0xe0, 0x48]);
  assert.deepEqual(keyBytes("ArrowUp", false), [0xe0, 0xc8]);
  assert.deepEqual(keyBytes("Digit0", true), [0x0b]);
  assert.deepEqual(keyBytes("F12", true), [0x58]);
  assert.equal(keyBytes("NoSuchKey", true), null);
});

test("every key the driver can type has a scancode", () => {
  const typed = "abcxyzABCXYZ0189 -=[];'`\\,./!@#$%^&*()_+{}:\"~|<>?\n";
  for (const char of typed) assert.ok(SCANCODES[keyFor(char).code] !== undefined, char);
  for (const name of ["Enter", "Tab", "Backspace", "Escape", "ArrowLeft", "F4"]) {
    assert.ok(SCANCODES[keyFor(name).code] !== undefined, name);
  }
  assert.equal(keyFor("A").shift, true);
  assert.equal(keyFor("a").shift, false);
});

test("records: a port in the top byte, the pointer's pixel clamped to the screen", () => {
  assert.equal(record(1, 0x1ff), 0x010001ff);
  assert.equal(pointerRecord(600, 200, 1024, 768), (2 << 24 | 600 | 200 << 12) >>> 0);
  assert.equal(pointerRecord(-5, 9999, 1024, 768), (2 << 24 | 0 | 767 << 12) >>> 0);
  assert.equal(pointerRecord(4000, 0, 1024, 768), (2 << 24 | 1023) >>> 0);
});

test("a motionless packet carries the buttons and the wheel", () => {
  const bytes = (records) => records.map((r) => r & 0xff);
  assert.deepEqual(bytes(packet(1, 0)), [0x09, 0, 0, 0]);
  assert.deepEqual(bytes(packet(7, 2)), [0x0f, 0, 0, 2]);
  assert.deepEqual(bytes(packet(0, -1)), [0x08, 0, 0, 0xff]);
  assert.deepEqual(bytes(packet(0, 40)), [0x08, 0, 0, 7]);
  assert.ok(packet(0, 0).every((r) => r >>> 24 === 1));
});

/** A ring of `slots` at word 8 of a fresh memory. */
function ring(slots) {
  const words = new Int32Array(new SharedArrayBuffer((8 + 4 + slots) * 4));
  return { words, ring: new Ring(words, 8 * 4, slots), base: 8 };
}

test("the ring wraps, rings the bell on each batch, and refuses what does not fit", () => {
  const { words, ring: r, base } = ring(4);
  r.push([1, 2, 3]);
  assert.deepEqual([words[base], words[base + 3]], [3, 1]);
  words[base + 1] = 3; // the kernel took them
  r.push([4, 5, 6]);
  assert.deepEqual([...words.slice(base + 4, base + 8)], [5, 6, 3, 4]);
  assert.equal(words[base], 6);
  assert.equal(r.push([7, 8]), false); // three held, one free
  assert.equal(words[base], 6, "nothing written");
  assert.equal(words[base + 2], 1, "a key refused is a loss told");
  assert.equal(words[base + 3], 3, "the bell rang anyway");
  assert.deepEqual([r.sent, r.dropped], [6, 2]);
  // Until the kernel took the loss, nothing more goes in, even what fits.
  assert.equal(r.push([9]), false);
  words[base + 2] = 0;
  assert.equal(r.push([9]), true);
  assert.equal(words[base], 7);
});

test("a refused pointer batch is no loss: the page only waits for room", async () => {
  const { words, ring: r, base } = ring(2);
  assert.equal(r.push(packet(1, 0)), false);
  assert.equal(words[base + 2], 2, "waits");
  assert.equal(r.push([pointerRecord(1, 1, 8, 8)]), true, "what fits still goes");
  const room = r.room();
  Atomics.store(words, base + 2, 0); // the kernel drained,
  Atomics.notify(words, base + 2); // and wakes the page
  await room;
  await r.room(); // nothing waits: at once
});

test("the ring's indices wrap past 2^32", () => {
  const { words, ring: r, base } = ring(4);
  words[base] = -1; // head 0xffffffff
  words[base + 1] = -1;
  r.push([9, 10]);
  assert.equal(words[base] >>> 0, 1);
  assert.equal(words[base + 4 + (0xffffffff % 4)], 9);
  assert.equal(words[base + 4 + 0], 10);
});

test("keys held across a loss are pressed again once the kernel took it", () => {
  const { words, ring: r, base } = ring(3);
  let retries = 0;
  const keys = new Keys(r, () => (retries += 1));
  keys.press("ShiftLeft"); // one slot
  keys.press("ArrowUp"); // two more: the ring is full
  keys.press("KeyA"); // refused: a loss, both held keys to press again
  assert.equal(words[base + 2], 1, "the loss is told");
  assert.deepEqual([...keys.downs].sort(), ["ArrowUp", "KeyA", "ShiftLeft"]);
  assert.equal(retries, 1, "one retry asked for");
  keys.release("ArrowUp"); // up before it was pressed again: forgotten
  assert.equal(words[base], 3, "nothing sent for it");
  words[base + 1] = words[base]; // the kernel drained,
  words[base + 2] = 0; // let every key go and took the loss
  keys.retry();
  assert.deepEqual([...keys.held].sort(), ["KeyA", "ShiftLeft"]);
  assert.equal(keys.downs.size, 0);
  keys.release("KeyB"); // never down: nothing
  assert.equal(words[base], 5);
});

test("a press again refused is a loss again: all held are pressed once more", () => {
  const { words, ring: r, base } = ring(3);
  const keys = new Keys(r, () => {});
  for (const code of ["ShiftLeft", "KeyA", "KeyB"]) keys.press(code);
  keys.press("KeyC"); // refused: all four to press again
  words[base + 1] = words[base]; // the kernel drained and took the loss
  words[base + 2] = 0;
  r.push([0, 0]); // something else takes two of the three slots
  keys.retry(); // one press fits, the next is refused
  assert.equal(words[base + 2], 1, "a loss again");
  assert.equal(keys.held.size, 0, "the key pressed again is to be pressed once more");
  assert.equal(keys.downs.size, 4);
});

test("a click the full ring refused whole is sent as both its edges", async () => {
  globalThis.window = { addEventListener() {} };
  const canvas = { addEventListener() {}, setPointerCapture() {} };
  const memory = { buffer: new SharedArrayBuffer((8 + 4 + 16) * 4) };
  const input = new Input(canvas, memory, { ring: 8 * 4, slots: 16 }, 64, 64);
  const words = new Int32Array(memory.buffer);
  input.ring.push(new Array(16).fill(0)); // full
  input.pointer(5, 5, 1); // the press, refused
  input.pointer(5, 5, 0); // the release, refused
  assert.deepEqual(input.edges, [1, 0]);
  assert.equal(words[8 + 2], 2, "the page waits for room");
  words[8 + 1] = words[8]; // the kernel drained,
  Atomics.store(words, 8 + 2, 0); // cleared the word
  Atomics.notify(words, 8 + 2); // and woke the page
  await new Promise((resolve) => setTimeout(resolve, 10));
  // The retry: the pointer, then a press packet and a release packet.
  assert.equal(words[8] - words[8 + 1], 1 + 4 + 4);
  assert.deepEqual([input.buttons, input.edges.length], [0, 0]);
  delete globalThis.window;
});
