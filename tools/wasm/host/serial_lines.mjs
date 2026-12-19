// The guest's serial lines out of the `/try/` page's terminal
// (`try_page.mjs`). The page writes the serial port into an xterm.js
// `Terminal` it keeps to itself; `preloadSource()` runs before the page's
// scripts, keeps that terminal when the page makes it, and gives the
// driver `window.__lazySerial(from)`: the lines finished since row `from`,
// read off the terminal's buffer (its cursor says which line is still
// being written, and each row says whether it continues the one before).
// Only new rows are read, so a read costs the page next to nothing.

/** The terminal's scrollback plus its rows in the bundle's page: once the
 * buffer is that long, old rows scroll away and row numbers move. */
export const ROWS_MAX = 20_000 + 16;

/** In the page, before its scripts: wrap the `Terminal` class xterm.js
 * puts on `self`, so the instance the page makes is kept. */
export function hookTerminal() {
  let wrapped;
  Object.defineProperty(globalThis, "Terminal", {
    configurable: true,
    enumerable: true,
    get: () => wrapped,
    set: (base) => {
      wrapped = class extends base {
        constructor(...args) {
          super(...args);
          globalThis.__lazyTerminal = this;
        }
      };
    },
  });
}

/** The lines of `buffer` (an xterm.js `IBuffer`) finished since row `from`,
 * and the row to read from next. The cursor's line is not finished; a
 * row marked `isWrapped` continues the line above it, whose own cells are
 * then kept whole (a wrap can fall on a space). */
export function finishedLines(buffer, from, rowsMax) {
  if (buffer.length >= rowsMax) return { error: "the page's terminal is full: lines would be missed" };
  let open = buffer.baseY + buffer.cursorY;
  while (open > 0 && buffer.getLine(open) && buffer.getLine(open).isWrapped) open--;
  // A cursor above what was read (a clear, a reset, a new terminal) would
  // make lines go unread without a word.
  if (from > open || from > buffer.length) return { error: "the page's terminal went back" };
  const lines = [];
  let at = from;
  while (at < open) {
    let text = "";
    for (;;) {
      const next = buffer.getLine(at + 1);
      const continued = at + 1 < open && Boolean(next && next.isWrapped);
      text += buffer.getLine(at).translateToString(!continued);
      at++;
      if (!continued) break;
    }
    if (text !== "") lines.push(text);
  }
  return { lines, next: Math.max(from, at) };
}

/** The script the driver installs before the page loads. */
export function preloadSource() {
  return `(${hookTerminal.toString()})();
const finishedLines = ${finishedLines.toString()};
window.__lazySerial = (from) => {
  const terminal = globalThis.__lazyTerminal;
  return terminal ? finishedLines(terminal.buffer.active, from, ${ROWS_MAX}) : null;
};`;
}
