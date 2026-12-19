// Self-test of the run's message order (workers.mjs `inOrder`):
// `node --test tools/wasm/host/workers.test.mjs` (a step of wasm.yml).

import { test } from "node:test";
import assert from "node:assert/strict";
import { inOrder } from "./workers.mjs";

test("a thread's start that arrives before its share is handled after it", () => {
  const seen = [];
  const accept = inOrder((message) => seen.push(message.op));
  // The creator numbered its share (0) in the spawn call; the Worker that
  // scheduled the thread numbered its start (1), but its port was faster.
  accept({ seq: 1, op: "start", slot: 7 });
  assert.deepEqual(seen, []);
  accept({ seq: 0, op: "share", slot: 7 });
  assert.deepEqual(seen, ["share", "start"]);
});

test("messages are handled in their numbers' order, each once", () => {
  const seen = [];
  const accept = inOrder((message) => seen.push(message.seq));
  for (const seq of [3, 0, 2, 5, 1, 4]) accept({ seq });
  assert.deepEqual(seen, [0, 1, 2, 3, 4, 5]);
});

test("nothing more is handled once the run stopped", () => {
  const seen = [];
  let over = false;
  const accept = inOrder((message) => {
    seen.push(message.seq);
    over = true;
  }, () => over);
  accept({ seq: 1 });
  accept({ seq: 0 });
  assert.deepEqual(seen, [0]);
});
