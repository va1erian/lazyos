// Self-test of the deadline timer's loop (timer.mjs):
// `node --test tools/wasm/host/timer.test.mjs` (a step of wasm.yml).

import { test } from "node:test";
import assert from "node:assert/strict";
import { Worker } from "node:worker_threads";
import { WAIT, decode, runTimer } from "./timer.mjs";

const word = () => new Int32Array(new SharedArrayBuffer(4));
class Stop extends Error {}

test("an answer is a time or a bell value", () => {
  assert.deepEqual(decode(2_500_000n), { ms: 2.5 });
  assert.deepEqual(decode(WAIT | 7n), { bell: 7 });
  // The kernel's u64 comes back as a signed i64.
  assert.deepEqual(decode(BigInt.asIntN(64, WAIT | 0xffffffffn)), { bell: -1 });
  // A bell wait with a timeout (an overrun limit, `preempt::pinned`).
  assert.deepEqual(decode(WAIT | (2000n << 32n) | 5n), { bell: 5, ms: 2000 });
  assert.deepEqual(decode(BigInt.asIntN(64, WAIT | (0x7fffffffn << 32n) | 1n)), {
    bell: 1,
    ms: 0x7fffffff,
  });
});

test("a bell wait with a timeout ends at the timeout", () => {
  const answers = [WAIT | (40n << 32n) | 0n];
  const start = process.hrtime.bigint();
  assert.throws(
    () =>
      runTimer(
        () => {
          if (!answers.length) throw new Stop();
          return answers.shift();
        },
        word(),
        0,
        word(),
      ),
    Stop,
  );
  const took = process.hrtime.bigint() - start;
  assert.ok(took >= 35_000_000n && took < 5_000_000_000n, `waited ${took} ns`);
});

test("a bell that moved on ends the wait at once", () => {
  const bell = word();
  bell[0] = 3;
  const answers = [WAIT | 2n, WAIT | 2n];
  const start = Date.now();
  assert.throws(
    () =>
      runTimer(
        () => {
          if (!answers.length) throw new Stop();
          return answers.shift();
        },
        bell,
        0,
        word(),
      ),
    Stop,
  );
  assert.ok(Date.now() - start < 1000);
});

test("a time is slept", () => {
  const answers = [30_000_000n];
  const start = process.hrtime.bigint();
  assert.throws(
    () =>
      runTimer(
        () => {
          if (!answers.length) throw new Stop();
          return answers.shift();
        },
        word(),
        0,
        word(),
      ),
    Stop,
  );
  assert.ok(process.hrtime.bigint() - start >= 25_000_000n);
});

test("a ring wakes a timer waiting on the bell", async () => {
  const bell = word();
  // A Worker waits on the bell at value 0; this thread rings it.
  const source = `
    const { workerData, parentPort } = require("node:worker_threads");
    import(workerData.timer).then(({ runTimer, WAIT }) => {
      const bell = new Int32Array(workerData.bell);
      let steps = 0;
      try {
        runTimer(() => { if (steps++) throw new Error("woke"); return WAIT; }, bell, 0,
          new Int32Array(new SharedArrayBuffer(4)));
      } catch (error) { parentPort.postMessage(String(error.message)); }
    });`;
  const worker = new Worker(source, {
    eval: true,
    workerData: { bell: bell.buffer, timer: new URL("./timer.mjs", import.meta.url).href },
  });
  const woke = new Promise((resolve) => worker.once("message", resolve));
  await new Promise((resolve) => setTimeout(resolve, 100));
  Atomics.add(bell, 0, 1);
  Atomics.notify(bell, 0);
  assert.equal(await woke, "woke");
  await worker.terminate();
});
