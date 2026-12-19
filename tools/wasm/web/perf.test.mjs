// The page's measuring window (`perf.mjs`), on a fake page:
// `node --test tools/wasm/web/perf.test.mjs`.

import test from "node:test";
import assert from "node:assert/strict";
import { CAP, Perf } from "./perf.mjs";

function fakePage() {
  const screen = { stats: { frames: 10, rows: 900 } };
  const input = { stats: { packets: 7 } };
  return { screen, input };
}

test("nothing is kept while no window is open", () => {
  const perf = new Perf(fakePage());
  perf.drawn(5, 1, 2);
  perf.answered(3);
  perf.begin();
  assert.deepEqual(perf.end().drawnAt, []);
});

test("a window keeps every draw and answer, past the rings' 512", () => {
  const page = fakePage();
  const perf = new Perf(page);
  const since = perf.begin();
  for (let i = 0; i < 800; i++) perf.drawn(since + i, 0.5, i % 2 ? null : 3);
  perf.answered(12);
  page.screen.stats.frames += 800;
  page.screen.stats.rows += 40;
  page.input.stats.packets += 5;
  const window = perf.end();
  assert.equal(window.since, since);
  assert.ok(window.until >= since);
  assert.deepEqual([window.frames, window.rows, window.inputs], [800, 40, 5]);
  assert.equal(window.drawnAt.length, 800);
  assert.equal(window.drawMs.length, 800);
  assert.equal(window.wakeMs.length, 400);
  assert.deepEqual(window.inputToPixelMs, [12]);
  // Closed: later draws are not kept, and the window taken is unchanged.
  perf.drawn(1, 1, 1);
  assert.equal(window.drawnAt.length, 800);
  assert.deepEqual(perf.end().drawnAt, []);
});

test("a window left open stops growing at its cap", () => {
  const perf = new Perf(fakePage());
  perf.begin();
  for (let i = 0; i < CAP + 10; i++) perf.answered(i);
  assert.equal(perf.window.inputToPixelMs.length, CAP);
});

test("a page with no screen or input yet gives an empty window", () => {
  const perf = new Perf({ screen: null, input: null });
  perf.begin();
  const window = perf.end();
  assert.deepEqual([window.frames, window.rows, window.inputs, window.drawnAt.length], [0, 0, 0, 0]);
});
