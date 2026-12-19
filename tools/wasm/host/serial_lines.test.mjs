// `node --test tools/wasm/host/serial_lines.test.mjs`

import test from "node:test";
import assert from "node:assert/strict";
import { finishedLines, hookTerminal, preloadSource } from "./serial_lines.mjs";

/** A buffer of `rows` ([text, isWrapped]), `cols` wide, the cursor on row
 * `cursor`. */
function buffer(rows, cursor, cols = 6) {
  return {
    length: rows.length,
    baseY: 0,
    cursorY: cursor,
    getLine: (i) =>
      i < rows.length
        ? {
            isWrapped: rows[i][1],
            translateToString: (trim) => (trim ? rows[i][0].trimEnd() : rows[i][0].padEnd(cols)),
          }
        : undefined,
  };
}

test("rows above the cursor are finished, its own is not", () => {
  const rows = [["a", false], ["b", false], ["c", false], ["", false]];
  assert.deepEqual(finishedLines(buffer(rows, 2), 0, 100), { lines: ["a", "b"], next: 2 });
  assert.deepEqual(finishedLines(buffer(rows, 3), 2, 100), { lines: ["c"], next: 3 });
});

test("a line followed by quiet is finished once the cursor leaves it", () => {
  const rows = [["SHELL:UP:PASS", false], ["", false], ["", false]];
  assert.deepEqual(finishedLines(buffer(rows, 1), 0, 100).lines, ["SHELL:UP:PASS"]);
});

test("a wrapped line is one line, kept whole where the wrap fell on a space", () => {
  const rows = [["abc de", false], ["f", true], ["x", false], ["", false]];
  assert.deepEqual(finishedLines(buffer(rows, 3), 0, 100).lines, ["abc def", "x"]);
  const spaced = [["abcde ", false], ["fg", true], ["", false]];
  assert.deepEqual(finishedLines(buffer(spaced, 2), 0, 100).lines, ["abcde fg"]);
});

test("a wrapped line the cursor is still on waits", () => {
  const rows = [["x", false], ["abcdef", false], ["gh", true]];
  assert.deepEqual(finishedLines(buffer(rows, 2), 0, 100), { lines: ["x"], next: 1 });
});

test("a terminal that went back is an error, not lines skipped", () => {
  const rows = [["a", false], ["", false]];
  assert.match(finishedLines(buffer(rows, 1), 3, 100).error, /went back/);
});

test("blank rows are skipped, and a full terminal is an error", () => {
  const rows = [["a", false], ["", false], ["b", false], ["", false]];
  assert.deepEqual(finishedLines(buffer(rows, 3), 0, 100).lines, ["a", "b"]);
  assert.match(finishedLines(buffer(rows, 3), 0, 4).error, /full/);
});

test("the hook keeps the terminal the page makes from the class it is given", () => {
  const saved = Object.getOwnPropertyDescriptor(globalThis, "Terminal");
  try {
    hookTerminal();
    globalThis.Terminal = class {
      constructor(options) {
        this.options = options;
      }
    };
    const made = new globalThis.Terminal({ cols: 140 });
    assert.equal(globalThis.__lazyTerminal, made);
    assert.equal(made.options.cols, 140);
  } finally {
    delete globalThis.Terminal;
    delete globalThis.__lazyTerminal;
    if (saved) Object.defineProperty(globalThis, "Terminal", saved);
  }
});

test("the preload is a script that parses", () => {
  assert.doesNotThrow(() => new Function(preloadSource()));
});
