// Named pointer targets for the browser harness (stage WA3b): a step says
// where to click by a name the guest printed, not by a measured pixel, as
// the QEMU sessions do (`tools/screenshot/session_pointer.py`, issue #538).
// The guest prints, on a volume with the UI probe's marker:
//
//   UI:RECT x= y= w= h= name=<name>                 (screen pixels)
//   UI:WIDGET x= y= w= h= name=<w> window=<title>   (inside the window)
//
// `xuid` prints `name=window:<title>` for each window's content, LazyShell
// `taskbar:start` and `menu:<label>` for its start menu's rows. A target is
// `{window, widget?, offset?}`, `{menu, offset?}` or `{target, offset?}`;
// it resolves to its rectangle's centre plus the offset, from the newest
// line for its name, or to null while no such line was seen.

const RECT = /UI:RECT x=(-?\d+) y=(-?\d+) w=(\d+) h=(\d+) name=(.*)$/;
const WIDGET = /UI:WIDGET x=(-?\d+) y=(-?\d+) w=(\d+) h=(\d+) name=(\S+) window=(.*)$/;
const KEYS = new Set(["window", "widget", "menu", "target", "offset"]);

/** The newest `UI:RECT` named `name` in `lines`, as [x, y, w, h]. */
export function rectOf(lines, name) {
  let found = null;
  for (const line of lines) {
    const match = RECT.exec(line);
    if (match && match[5].trim() === name) found = match.slice(1, 5).map(Number);
  }
  return found;
}

/** The newest `UI:WIDGET` `name` of the window titled `window`. */
export function widgetOf(lines, window, name) {
  let found = null;
  for (const line of lines) {
    const match = WIDGET.exec(line);
    if (match && match[5] === name && match[6].trim() === window) found = match.slice(1, 5).map(Number);
  }
  return found;
}

/** Throws for a target that is not one of the three forms. */
export function check(target) {
  if (target === null || typeof target !== "object" || Array.isArray(target)) {
    throw new Error(`click_at: a target is an object, got ${JSON.stringify(target)}`);
  }
  const unknown = Object.keys(target).filter((key) => !KEYS.has(key));
  const kinds = ["window", "menu", "target"].filter((key) => key in target).length;
  if (unknown.length || kinds !== 1) {
    throw new Error(`click_at: exactly one of window/menu/target (plus widget, offset): ${JSON.stringify(target)}`);
  }
  if ("widget" in target && !("window" in target)) throw new Error(`click_at: a widget needs its window: ${JSON.stringify(target)}`);
  const offset = target.offset;
  if (offset !== undefined && !(Array.isArray(offset) && offset.length === 2 && offset.every(Number.isInteger))) {
    throw new Error(`click_at: an offset is [dx, dy]: ${JSON.stringify(target)}`);
  }
}

/** The screen rectangle `target` names, or null while unseen. */
function named(target, lines) {
  if ("menu" in target) return rectOf(lines, `menu:${target.menu}`);
  if ("target" in target) return rectOf(lines, String(target.target));
  const window = rectOf(lines, `window:${target.window}`);
  if (window === null || !("widget" in target)) return window;
  const widget = widgetOf(lines, String(target.window), String(target.widget));
  return widget === null ? null : [window[0] + widget[0], window[1] + widget[1], widget[2], widget[3]];
}

/** The pixel `target` names in `lines`, or null while unseen. */
export function resolve(target, lines) {
  check(target);
  const rect = named(target, lines);
  if (rect === null) return null;
  const [dx, dy] = target.offset || [0, 0];
  return [rect[0] + Math.floor(rect[2] / 2) + dx, rect[1] + Math.floor(rect[3] / 2) + dy];
}
