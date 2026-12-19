// The drag of the WA5 measures (`drag.mjs`), against a page that records
// what it was sent: `node --test tools/wasm/host/drag.test.mjs`.

import test from "node:test";
import assert from "node:assert/strict";
import { check, drag, path, triangle } from "./drag.mjs";

const STEP = { frames: 6, interval: 1, amplitude: [100, 40], period: 4 };

test("the triangle goes up to 1 and back each period", () => {
  assert.deepEqual([0, 0.25, 0.5, 0.75, 1, 1.5].map(triangle), [0, 0.5, 1, 0.5, 0, 1]);
});

test("the path goes left and back, and down more slowly, every move moving", () => {
  const points = path([500, 200], 8, [100, 40], 4);
  assert.equal(points.length, 8);
  assert.deepEqual(points.slice(0, 4), [[450, 210], [400, 220], [450, 230], [500, 240]]);
  for (let i = 1; i < points.length; i++) assert.notDeepEqual(points[i], points[i - 1]);
});

test("a step's numbers are checked", () => {
  check(STEP);
  for (const bad of [
    { ...STEP, frames: 1 },
    { ...STEP, frames: 5001 },
    { ...STEP, interval: 0 },
    { ...STEP, period: 1.5 },
    { ...STEP, amplitude: [1] },
    { ...STEP, amplitude: [1, -2] },
  ]) {
    assert.throws(() => check(bad), /drag:/);
  }
});

test("a drag presses, moves with the button held, releases, and returns the page's window", async () => {
  const sent = [];
  const page = {
    move: async (at) => sent.push(["move", at]),
    down: async (at) => sent.push(["down", at]),
    drag: async (at) => sent.push(["drag", at]),
    up: async (at) => sent.push(["up", at]),
  };
  const asked = [];
  const evaluate = async (expression) => {
    asked.push(expression);
    return expression.includes("perf.end") ? { since: 1, until: 2, frames: 3, drawnAt: [] } : null;
  };
  const result = await drag(page, evaluate, [500, 200], STEP);
  const kinds = sent.map(([kind]) => kind);
  assert.deepEqual(kinds, ["move", "down", "drag", "drag", "drag", "drag", "drag", "drag", "up"]);
  assert.deepEqual(sent.at(-1)[1], result.to);
  assert.equal(result.moves, 6);
  assert.equal(result.frames, 3);
  assert.equal(result.lateMs.length, 6);
  // The window opens after the screen settled and closes after the release.
  assert.ok(asked.indexOf("window.lazyos.perf.begin()") > asked.indexOf("window.lazyos.settled()"));
  assert.equal(asked.at(-1), "window.lazyos.perf.end()");
});

test("a move that fails still lets the button go", async () => {
  const sent = [];
  const page = {
    move: async () => {},
    down: async () => {},
    drag: async (at) => {
      if (sent.length === 0) sent.push(["drag", at]);
      else throw new Error("gone");
    },
    up: async (at) => sent.push(["up", at]),
  };
  await assert.rejects(drag(page, async () => null, [500, 200], STEP), /gone/);
  assert.deepEqual(sent.map(([kind]) => kind), ["drag", "up"]);
  assert.deepEqual(sent[1][1], sent[0][1]);
});

test("a release that fails after a failed move keeps the move's error", async () => {
  const page = {
    move: async () => {},
    down: async () => {},
    drag: async () => {
      throw new Error("gone");
    },
    up: async () => {
      throw new Error("closed");
    },
  };
  await assert.rejects(drag(page, async () => null, [500, 200], STEP), /gone/);
});

test("a drag's start is the press", async () => {
  const before = Date.now();
  const page = { move: async () => {}, down: async () => {}, drag: async () => {}, up: async () => {} };
  const result = await drag(page, async () => ({}), [500, 200], STEP);
  assert.ok(result.pressedAt >= before && result.pressedAt <= before + result.sentMs + 1000);
});

test("a bad step sends nothing", async () => {
  const page = { move: async () => assert.fail("moved") };
  await assert.rejects(drag(page, async () => null, [0, 0], { ...STEP, frames: 0 }), /drag:/);
});
