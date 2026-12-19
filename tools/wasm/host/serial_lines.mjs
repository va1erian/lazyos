// The guest's serial lines out of the `/try/` page's terminal
// (`try_page.mjs`): its `window.serialText()` gives the terminal's rows,
// right-trimmed, a long line wrapped onto rows of `cols` characters. This
// turns successive copies of that text into the lines finished since the
// last copy, each once.

/** The terminal's width in the bundle's page (`new Terminal({ cols })`). */
export const COLS = 140;
/** Its scrollback plus its rows: once full, old rows scroll away and the
 * row count no longer says what is new. */
export const ROWS_MAX = 20_000 + 16;

export class SerialLines {
  constructor(cols = COLS, rowsMax = ROWS_MAX) {
    this.cols = cols;
    this.rowsMax = rowsMax;
    this.consumed = 0;
  }

  /** The lines finished in `text` since the last call. The last row with
   * text may still be growing, so it waits for a row after it; a row of
   * exactly `cols` characters continues on the next. */
  take(text) {
    const rows = String(text).split("\n");
    if (rows.length >= this.rowsMax) throw new Error("the page's terminal is full: lines would be missed");
    if (rows.length < this.consumed) throw new Error("the page's terminal lost rows");
    let end = rows.length;
    while (end > 0 && rows[end - 1] === "") end--;
    // The last row with text, and the rows it continues, are not finished.
    end--;
    while (end > 0 && rows[end - 1].length === this.cols) end--;
    const lines = [];
    let at = this.consumed;
    while (at < end) {
      let line = rows[at++];
      while (rows[at - 1].length === this.cols && at < end) line += rows[at++];
      if (line !== "") lines.push(line);
    }
    this.consumed = Math.max(this.consumed, at);
    return lines;
  }
}
