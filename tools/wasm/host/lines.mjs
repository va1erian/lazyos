// How the browser driver (`browser.mjs`) finds a console line it waits
// for, the way its judge does (`browser_judge.py` `has`). `lines.test.mjs`
// is its self-test.

/** Whether `line` holds `text` as a whole value: followed by whitespace
 * or the line's end, so `buttons=0x1` is not found in `buttons=0x10`. */
export function holds(line, text) {
  for (let at = line.indexOf(text); at >= 0; at = line.indexOf(text, at + 1)) {
    const next = line[at + text.length];
    if (next === undefined || /\s/.test(next)) return true;
  }
  return false;
}
