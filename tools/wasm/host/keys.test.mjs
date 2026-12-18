// The harness's keys (`keys.mjs`): the DevTools key of a character or a
// name, and the WebDriver BiDi actions Firefox gets for the same key
// (`bidi.mjs`), which must give the page the same `code` (checked live by
// running both browsers; this pins the table).

import { test } from "node:test";
import assert from "node:assert/strict";
import { keyFor, webDriverKeys } from "./keys.mjs";

const press = (value) => [
  { type: "keyDown", value },
  { type: "keyUp", value },
];

test("a plain character is its own WebDriver value", () => {
  assert.deepEqual(webDriverKeys("a"), press("a"));
  assert.deepEqual(webDriverKeys(","), press(","));
  assert.deepEqual(webDriverKeys(" "), press(" "));
});

test("a shifted character holds Shift around it, as the DevTools path", () => {
  for (const char of ["A", "!", "?"]) {
    assert.equal(keyFor(char).shift, true);
    assert.deepEqual(webDriverKeys(char), [{ type: "keyDown", value: "" }, ...press(char), { type: "keyUp", value: "" }]);
  }
});

test("Enter is WebDriver's Return, not the keypad's Enter", () => {
  assert.deepEqual(webDriverKeys("Enter"), press(""));
  assert.deepEqual(webDriverKeys("\n"), press(""));
});

test("named keys map to WebDriver's code points", () => {
  const expected = { Tab: "", Backspace: "", Escape: "", ArrowLeft: "", ArrowDown: "", F1: "", F12: "", Delete: "" };
  for (const [name, value] of Object.entries(expected)) assert.deepEqual(webDriverKeys(name), press(value), name);
});

test("a key neither path knows is refused", () => {
  assert.throws(() => webDriverKeys("NumLock"));
  assert.throws(() => keyFor("é"));
});
