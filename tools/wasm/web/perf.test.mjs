// The page's measuring window (`perf.mjs`), on a fake page:
// `node --test tools/wasm/web/perf.test.mjs`.

import test from "node:test";
import assert from "node:assert/strict";
import { Perf } from "./perf.mjs";

function fakePage() {
  const screen = { stats: { frames: 10, rows: 900, drawMs: [1, 2], wakeMs: [3], drawnAt: [100, 116] } };
  const input = { stats: { packets: 7 } };
  return { screen, input, inputToPixelMs: [9, 9] };
}

test("begin empties the rings in place and end returns what came since", () => {
  const page = fakePage();
  const { drawMs, drawnAt } = page.screen.stats;
  const perf = new Perf(page);
  const since = perf.begin();
  // The screen and the page keep appending to the same arrays.
  assert.equal(page.screen.stats.drawMs, drawMs);
  assert.deepEqual([drawMs, drawnAt, page.inputToPixelMs].map((list) => list.length), [0, 0, 0]);
  page.screen.stats.frames += 2;
  page.screen.stats.rows += 40;
  page.input.stats.packets += 5;
  drawMs.push(0.5);
  drawnAt.push(since + 16, since + 33);
  page.inputToPixelMs.push(12);
  const window = perf.end();
  assert.equal(window.since, since);
  assert.ok(window.until >= since);
  assert.deepEqual([window.frames, window.rows, window.inputs], [2, 40, 5]);
  assert.deepEqual(window.drawMs, [0.5]);
  assert.deepEqual(window.drawnAt, [since + 16, since + 33]);
  assert.deepEqual(window.inputToPixelMs, [12]);
  // A copy: later draws do not change a window already taken.
  drawMs.push(7);
  assert.deepEqual(window.drawMs, [0.5]);
});

test("a page with no screen or input yet gives an empty window", () => {
  const page = { screen: null, input: null, inputToPixelMs: [] };
  const perf = new Perf(page);
  perf.begin();
  const window = perf.end();
  assert.deepEqual([window.frames, window.rows, window.inputs, window.drawnAt.length], [0, 0, 0, 0]);
});
