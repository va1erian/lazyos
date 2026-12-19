// The browser harness's named pointer targets (`pointer.mjs`), against the
// lines the guest prints: `node --test tools/wasm/host/pointer.test.mjs`.

import test from "node:test";
import assert from "node:assert/strict";
import { check, rectOf, resolve } from "./pointer.mjs";

const LINES = [
  "[  1.0] UI:RECT x=10 y=20 w=100 h=50 name=window:Log in",
  "UI:RECT x=0 y=736 w=80 h=32 name=taskbar:start",
  "UI:WIDGET x=5 y=6 w=20 h=10 name=ok window=Log in",
  "UI:RECT x=300 y=200 w=420 h=250 name=window:Log in",
  "UI:RECT x=4 y=500 w=200 h=24 name=menu:Accessories",
  "UI:RECT x=4 y=500 w=200 h=24 name=menu:Accessories and more",
];

test("the newest line for a name wins", () => {
  assert.deepEqual(rectOf(LINES, "window:Log in"), [300, 200, 420, 250]);
  assert.equal(rectOf(LINES, "window:Log"), null);
});

test("a window, a menu row and a target resolve to their centres", () => {
  assert.deepEqual(resolve({ window: "Log in" }, LINES), [510, 325]);
  assert.deepEqual(resolve({ window: "Log in", offset: [27, -63] }, LINES), [537, 262]);
  assert.deepEqual(resolve({ menu: "Accessories" }, LINES), [104, 512]);
  assert.deepEqual(resolve({ target: "taskbar:start", offset: [-10, 2] }, LINES), [30, 754]);
});

test("a widget is offset by its window", () => {
  assert.deepEqual(resolve({ window: "Log in", widget: "ok" }, LINES), [315, 211]);
});

test("a name not printed yet is null", () => {
  assert.equal(resolve({ menu: "Games" }, LINES), null);
  assert.equal(resolve({ window: "Log in", widget: "cancel" }, LINES), null);
  assert.equal(resolve({ window: "Calculator" }, []), null);
});

test("malformed targets are refused", () => {
  for (const bad of [null, [1, 2], {}, { window: "a", menu: "b" }, { widget: "w" }, { menu: "a", offset: [1] },
    { menu: "a", offset: [1.5, 2] }, { menu: "a", colour: "red" }]) {
    assert.throws(() => check(bad), /click_at/, JSON.stringify(bad));
  }
});
