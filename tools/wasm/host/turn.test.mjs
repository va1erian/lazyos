// Self-test of `takeTurn` (turn.mjs): `node --test tools/wasm/host/turn.test.mjs`
// (a step of wasm.yml).

import { test } from "node:test";
import assert from "node:assert/strict";
import { Worker } from "node:worker_threads";
import { Leave, takeTurn } from "./turn.mjs";

const fresh = () => new Int32Array(new SharedArrayBuffer(8));
const never = () => false;

test("a turn already named is taken and the word goes back to 0", () => {
  const words = fresh();
  words[0] = 4096;
  takeTurn(words, 0, 4096, never);
  assert.equal(words[0], 0);
});

test("a stale Worker leaves without touching the word", () => {
  const words = fresh();
  words[0] = 4096;
  assert.throws(() => takeTurn(words, 0, 4096, () => true), Leave);
  assert.equal(words[0], 4096);
});

test("a turn taken as the slot moves on is given back", () => {
  const words = fresh();
  words[0] = 4096;
  let checks = 0;
  // Fresh at the first check, stale right after the swap.
  assert.throws(() => takeTurn(words, 0, 4096, () => checks++ > 0), Leave);
  assert.equal(words[0], 4096);
});

test("a wake for another frame does not end the wait; its own does", async () => {
  const words = fresh();
  // A Worker waits at frame 8192; this thread names 4096 first, then 8192.
  const source = `
    const { workerData, parentPort } = require("node:worker_threads");
    import(workerData.turn).then(({ takeTurn }) => {
      const words = new Int32Array(workerData.buffer);
      parentPort.postMessage("waiting");
      takeTurn(words, 0, 8192, () => false);
      parentPort.postMessage(Atomics.load(words, 1));
    });`;
  const worker = new Worker(source, {
    eval: true,
    workerData: { buffer: words.buffer, turn: new URL("./turn.mjs", import.meta.url).href },
  });
  const messages = [];
  const next = () => new Promise((resolve) => worker.once("message", resolve));
  messages.push(await next());
  // Another frame's wake: the waiter must keep waiting (it would report the
  // marker word, still 0, if it returned now).
  Atomics.store(words, 0, 4096);
  Atomics.notify(words, 0);
  await new Promise((resolve) => setTimeout(resolve, 50));
  assert.equal(Atomics.load(words, 0), 4096, "the wrong frame's turn was taken");
  Atomics.store(words, 1, 77);
  Atomics.store(words, 0, 8192);
  Atomics.notify(words, 0);
  messages.push(await next());
  await worker.terminate();
  assert.deepEqual(messages, ["waiting", 77]);
  assert.equal(Atomics.load(words, 0), 0);
});

test("a retired Worker woken by its slot's notify leaves and can wait again", async () => {
  // Word 0 is the slot's turn, word 2 its generation (`threads::retire`
  // moves it on and notifies the turn word). The Worker reports `left`,
  // then waits for a new turn the way a recycled Worker does.
  const words = new Int32Array(new SharedArrayBuffer(12));
  const source = `
    const { workerData, parentPort } = require("node:worker_threads");
    import(workerData.turn).then(({ Leave, takeTurn }) => {
      const words = new Int32Array(workerData.buffer);
      const stale = (generation) => () => Atomics.load(words, 2) !== generation;
      parentPort.postMessage("waiting");
      try {
        takeTurn(words, 0, 8192, stale(0));
        parentPort.postMessage("ran");
      } catch (error) {
        parentPort.postMessage(error instanceof Leave ? "left" : String(error));
      }
      takeTurn(words, 0, 8192, stale(1));
      parentPort.postMessage("ran again");
    });`;
  const worker = new Worker(source, {
    eval: true,
    workerData: { buffer: words.buffer, turn: new URL("./turn.mjs", import.meta.url).href },
  });
  const next = () => new Promise((resolve) => worker.once("message", resolve));
  assert.equal(await next(), "waiting");
  Atomics.add(words, 2, 1);
  Atomics.notify(words, 0);
  assert.equal(await next(), "left");
  Atomics.store(words, 0, 8192);
  Atomics.notify(words, 0);
  assert.equal(await next(), "ran again");
  await worker.terminate();
  assert.equal(Atomics.load(words, 0), 0);
});
