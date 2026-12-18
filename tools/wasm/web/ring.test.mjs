// The page's input ring under two threads at once (stage WA3): a Worker
// writes through `input.mjs`'s `Ring` and `Outbox`, as the page does, while
// this thread drains it as `platform::web::input::drain` does (a batch at
// most, the lost word's LOSS and WAITS, its compare-and-swap and wake).
// Checked: every record arrives once and in order, a page that waits for
// room is always woken (no lost wake in the race of the two swaps), and
// past the outbox's cap the losses are told and nothing reorders.
//
//   node --test tools/wasm/web/ring.test.mjs

import assert from "node:assert/strict";
import { test } from "node:test";
import { isMainThread, parentPort, Worker, workerData } from "node:worker_threads";
import { Outbox, record, Ring } from "./input.mjs";

const SLOTS = 64;
const BATCH = 16;
const LOSS = 1;
const WAITS = 2;
/** The ring's header (head, tail, lost, bell) at word 0, then the slots. */
const HEAD = 0;
const TAIL = 1;
const LOST = 2;
const BELL = 3;

if (!isMainThread) {
  await produce(workerData);
}

/** The page's side: `count` records with their sequence number, in
 * batches of 1 to 8, through an outbox of `cap`; then tell the totals. */
async function produce({ memory, count, cap }) {
  const ring = new Ring(new Int32Array(memory), 0, SLOTS);
  const box = new Outbox(ring, cap);
  let next = 0;
  while (next < count) {
    const size = Math.min(count - next, 1 + (next % 8));
    const records = [];
    for (let at = 0; at < size; at++) records.push(record(1, next + at));
    next += size;
    box.send(records);
    // Let the outbox's wait for room run now and then, as a page's event
    // loop would between input events.
    if (next % 64 < 8) await new Promise((resolve) => setImmediate(resolve));
  }
  while (box.queue.length !== 0) await new Promise((resolve) => setImmediate(resolve));
  parentPort.postMessage({ sent: count, dropped: box.dropped });
}

/** The kernel's side: one drain, as `platform::web::input::drain`. */
function drain(words, out, seen) {
  const tail = Atomics.load(words, TAIL) >>> 0;
  const told = Atomics.load(words, LOST);
  const head = Atomics.load(words, HEAD) >>> 0;
  const waiting = (head - tail) >>> 0;
  assert.ok(waiting <= SLOTS, `a head ${waiting} ahead`);
  const count = Math.min(waiting, BATCH);
  for (let step = 0; step < count; step++) out.push(Atomics.load(words, 4 + ((tail + step) % SLOTS)) & 0xffffff);
  Atomics.store(words, TAIL, (tail + count) | 0);
  const caughtUp = count === waiting;
  if (told === LOSS && caughtUp) seen.losses += 1;
  if (told !== 0 && (caughtUp || told === WAITS) && Atomics.compareExchange(words, LOST, told, 0) === told) {
    if (told === WAITS) seen.waits += 1;
    Atomics.notify(words, LOST);
  }
  return count;
}

/** Run a producer of `count` records through an outbox of `cap` against a
 * drain that rests `restMs` between drains; resolves with what arrived. */
async function run(count, cap, restMs) {
  const memory = new SharedArrayBuffer((4 + SLOTS) * 4);
  const words = new Int32Array(memory);
  const worker = new Worker(new URL(import.meta.url), { workerData: { memory, count, cap } });
  const totals = new Promise((resolve, reject) => {
    worker.once("message", resolve);
    worker.once("error", reject);
  });
  let done = null;
  totals.then((value) => (done = value));
  const out = [];
  const seen = { losses: 0, waits: 0 };
  const started = Date.now();
  while (done === null || Atomics.load(words, HEAD) !== Atomics.load(words, TAIL) || Atomics.load(words, LOST) !== 0) {
    assert.ok(Date.now() - started < 60_000, `stuck at ${out.length} records`);
    const bell = Atomics.load(words, BELL);
    if (drain(words, out, seen) === 0) {
      // Sleep on the bell, as a sleeping CPU does, and let the message in.
      await new Promise((resolve) => setTimeout(resolve, 0));
      Atomics.wait(words, BELL, bell, 1);
    } else if (restMs > 0) {
      await new Promise((resolve) => setTimeout(resolve, restMs));
    }
  }
  const result = await totals;
  await worker.terminate();
  return { out, ...result, ...seen };
}

if (isMainThread) {
  test("every record arrives once and in order, the waiting page always woken", async () => {
    const count = 100_000;
    const { out, sent, dropped, losses, waits } = await run(count, 1 << 20, 0);
    assert.deepEqual([sent, dropped, losses], [count, 0, 0]);
    assert.ok(waits > 0, "the ring never filled: no page waited for room");
    assert.equal(out.length, count);
    for (let at = 0; at < count; at++) if (out[at] !== at) assert.fail(`record ${at} is ${out[at]}`);
  });

  test("past the cap a slow drain loses input, told, and nothing reorders", async () => {
    const count = 20_000;
    const { out, sent, dropped, losses } = await run(count, 32, 1);
    assert.ok(dropped > 0, "nothing was dropped: the test did not overflow");
    assert.ok(losses > 0, "no loss was told");
    assert.equal(out.length + dropped, sent);
    for (let at = 1; at < out.length; at++) if (out[at] <= out[at - 1]) assert.fail(`${out[at]} after ${out[at - 1]}`);
  });
}
