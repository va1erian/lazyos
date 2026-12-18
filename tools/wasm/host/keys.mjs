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

/** WebDriver's code points for named keys (the BiDi `value` of a key
 * action, `bidi.mjs`), from which Firefox derives the `code` the DevTools
 * path sets by hand. `Enter` is WebDriver's Return (\uE006): its Enter,
 * \uE007, is the keypad's. */
const WEBDRIVER = {
  Enter: "\uE006", Tab: "\uE004", Backspace: "\uE003", Escape: "\uE00C", Space: " ",
  ShiftLeft: "\uE008", ControlLeft: "\uE009", AltLeft: "\uE00A", Delete: "\uE017", Insert: "\uE016",
  Home: "\uE011", End: "\uE010", PageUp: "\uE00E", PageDown: "\uE00F",
  ArrowLeft: "\uE012", ArrowUp: "\uE013", ArrowRight: "\uE014", ArrowDown: "\uE015",
};
for (let n = 1; n <= 12; n++) WEBDRIVER[`F${n}`] = String.fromCharCode(0xe031 + n - 1);

/** The BiDi key actions that type one character or press a named key
 * (as `keyFor` names them): a shifted character holds Shift explicitly,
 * as the DevTools path does, so the page sees ShiftLeft and the key. */
export function webDriverKeys(name) {
  const { code, shift } = keyFor(name);
  const value = name.length > 1 || name === "\n" ? WEBDRIVER[code] : name;
  if (value === undefined) throw new Error(`no WebDriver key for ${JSON.stringify(name)}`);
  const press = [
    { type: "keyDown", value },
    { type: "keyUp", value },
  ];
  if (!shift) return press;
  const held = WEBDRIVER.ShiftLeft;
  return [{ type: "keyDown", value: held }, ...press, { type: "keyUp", value: held }];
}
