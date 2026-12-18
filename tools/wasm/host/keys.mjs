// The DevTools key of a character or a key name (stage WA3, `browser.mjs`):
// what `Input.dispatchKeyEvent` needs so the page sees the `code` its PS/2
// table knows (`../web/input.mjs`), on a US layout.

/** Shifted characters and the key that types them. */
const SHIFTED = {
  "!": "Digit1", "@": "Digit2", "#": "Digit3", $: "Digit4", "%": "Digit5", "^": "Digit6",
  "&": "Digit7", "*": "Digit8", "(": "Digit9", ")": "Digit0", _: "Minus", "+": "Equal",
  "{": "BracketLeft", "}": "BracketRight", ":": "Semicolon", '"': "Quote", "~": "Backquote",
  "|": "Backslash", "<": "Comma", ">": "Period", "?": "Slash",
};
/** Unshifted punctuation. */
const PLAIN = {
  "-": "Minus", "=": "Equal", "[": "BracketLeft", "]": "BracketRight", ";": "Semicolon",
  "'": "Quote", "`": "Backquote", "\\": "Backslash", ",": "Comma", ".": "Period", "/": "Slash",
  " ": "Space",
};
/** Named keys: their `key` value, and the text one types. */
const NAMED = { Enter: "\r", Tab: "\t", Backspace: "", Escape: "", Space: " " };

/** `{ code, key, text, shift }` for one character or a `KeyboardEvent.code`
 * name (`Enter`, `ArrowLeft`, `F4`). */
export function keyFor(name) {
  if (name.length > 1) {
    const text = NAMED[name] ?? "";
    const key = name === "Space" ? " " : name;
    return { code: name, key, text, shift: false };
  }
  if (/[a-z]/.test(name)) return { code: `Key${name.toUpperCase()}`, key: name, text: name, shift: false };
  if (/[A-Z]/.test(name)) return { code: `Key${name}`, key: name, text: name, shift: true };
  if (/[0-9]/.test(name)) return { code: `Digit${name}`, key: name, text: name, shift: false };
  if (name in PLAIN) return { code: PLAIN[name], key: name, text: name, shift: false };
  if (name in SHIFTED) return { code: SHIFTED[name], key: name, text: name, shift: true };
  if (name === "\n") return { code: "Enter", key: "Enter", text: "\r", shift: false };
  throw new Error(`no key types ${JSON.stringify(name)}`);
}
