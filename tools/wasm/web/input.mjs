// The page's keyboard and mouse as the kernel's PS/2 controller (stage WA3,
// `kernel/src/platform/web/input.rs`): DOM events become the bytes an i8042
// would hand over, set-1 scancodes and 4-byte IntelliMouse packets, written
// to the ring in the kernel's memory, and the ring's bell is rung. The
// kernel decodes them with its own PS/2 decoders, so everything past the
// ring (the raw bus `inputd` reads, a compositor's queue) is the PC's path.
//
// The pointer's position is absolute, as the DOM has it: one record with
// the pixel, which the kernel publishes as a tablet's `ABS_MOTION`; the
// buttons and the wheel come as PS/2 packets with no motion.

/** The ring's header words, before the slots. */
const HEAD = 0;
const TAIL = 1;
const LOST = 2;
/** The lost word's values (`platform::web::input`). */
const LOSS = 1;
const WAITS = 2;
const BELL = 3;
const SLOTS = 4;
/** A record: `payload` (24 bits) on `port` (bits 24..32). */
export const record = (port, payload) => ((port << 24) | (payload & 0xffffff)) >>> 0;
const KEYBOARD = 0;
const MOUSE = 1;
const POINTER = 2;

/** The pointer record for pixel `x, y`, clamped to a `width` x `height`
 * screen (twelve bits each). */
export function pointerRecord(x, y, width, height) {
  const cx = Math.max(0, Math.min(width - 1, Math.round(x)));
  const cy = Math.max(0, Math.min(height - 1, Math.round(y)));
  return record(POINTER, cx | (cy << 12));
}

/** Set-1 make codes, by `KeyboardEvent.code`; `[0xe0, code]` is extended. */
export const SCANCODES = (() => {
  const table = {
    Escape: 0x01, Backspace: 0x0e, Tab: 0x0f, Enter: 0x1c, Space: 0x39,
    ControlLeft: 0x1d, ShiftLeft: 0x2a, ShiftRight: 0x36, AltLeft: 0x38, CapsLock: 0x3a,
    Minus: 0x0c, Equal: 0x0d, BracketLeft: 0x1a, BracketRight: 0x1b, Semicolon: 0x27,
    Quote: 0x28, Backquote: 0x29, Backslash: 0x2b, Comma: 0x33, Period: 0x34, Slash: 0x35,
    ControlRight: [0xe0, 0x1d], AltRight: [0xe0, 0x38], MetaLeft: [0xe0, 0x5b],
    MetaRight: [0xe0, 0x5c], ArrowUp: [0xe0, 0x48], ArrowLeft: [0xe0, 0x4b],
    ArrowRight: [0xe0, 0x4d], ArrowDown: [0xe0, 0x50], Home: [0xe0, 0x47], End: [0xe0, 0x4f],
    PageUp: [0xe0, 0x49], PageDown: [0xe0, 0x51], Insert: [0xe0, 0x52], Delete: [0xe0, 0x53],
    NumpadEnter: [0xe0, 0x1c], IntlBackslash: 0x56, NumLock: 0x45, ScrollLock: 0x46,
    NumpadMultiply: 0x37, NumpadSubtract: 0x4a, NumpadAdd: 0x4e, NumpadDecimal: 0x53,
    NumpadDivide: [0xe0, 0x35], ContextMenu: [0xe0, 0x5d],
  };
  // The keypad's digits, by their set-1 codes.
  [0x52, 0x4f, 0x50, 0x51, 0x4b, 0x4c, 0x4d, 0x47, 0x48, 0x49].forEach((make, digit) => (table[`Numpad${digit}`] = make));
  "1234567890".split("").forEach((digit, at) => (table[`Digit${digit}`] = 0x02 + at));
  for (const [row, first] of [["QWERTYUIOP", 0x10], ["ASDFGHJKL", 0x1e], ["ZXCVBNM", 0x2c]]) {
    row.split("").forEach((letter, at) => (table[`Key${letter}`] = first + at));
  }
  for (let f = 1; f <= 10; f++) table[`F${f}`] = 0x3a + f;
  table.F11 = 0x57;
  table.F12 = 0x58;
  return table;
})();

/** The bytes of a key going down or up (`code` from the DOM), or null. */
export function keyBytes(code, down) {
  const make = SCANCODES[code];
  if (make === undefined) return null;
  const [prefix, byte] = Array.isArray(make) ? make : [null, make];
  const last = down ? byte : byte | 0x80;
  return prefix === null ? [last] : [prefix, last];
}

/** The PS/2 button bits of a DOM `buttons` mask (left, right, middle). */
export const buttonBits = (buttons) => (buttons & 1) | ((buttons & 2) ? 2 : 0) | ((buttons & 4) ? 4 : 0);

/** The records of one motionless 4-byte packet: `buttons` (PS/2 bits) and
 * `wheel` notches (positive toward the user, down; within -8..7). */
export function packet(buttons, wheel) {
  const bytes = [0x08 | (buttons & 7), 0, 0, Math.max(-8, Math.min(7, wheel)) & 0xff];
  return bytes.map((byte) => record(MOUSE, byte));
}

/** The ring in the kernel's memory, written as the kernel reads it. */
export class Ring {
  constructor(words, ring, slots) {
    this.words = words;
    this.base = ring >>> 2;
    this.slots = slots;
    this.sent = 0;
    this.dropped = 0;
  }

  /** Write `records` whole, then ring the bell; on no room, nothing is
   * written. Whether they were written.
   *
   * A refused key may be a release, so the kernel is told (the lost word
   * at LOSS), and lets every key go at its next drain; until then nothing
   * more is written, so no key pressed after the loss is let go with the
   * rest. A refused pointer batch is no loss (the page sends it again): the
   * word says only that the page waits for room (WAITS). Either way the
   * kernel clears the word after its drain and wakes `room()`. */
  push(records) {
    const { words, base, slots } = this;
    const head = Atomics.load(words, base + HEAD) >>> 0;
    const tail = Atomics.load(words, base + TAIL) >>> 0;
    const room = ((head - tail) >>> 0) + records.length <= slots;
    const written = room && Atomics.load(words, base + LOST) !== LOSS;
    if (!written) {
      this.dropped += records.length;
      if (records.some((record) => record >>> 24 === KEYBOARD)) Atomics.store(words, base + LOST, LOSS);
      else Atomics.compareExchange(words, base + LOST, 0, WAITS);
    } else {
      records.forEach((record, step) => {
        Atomics.store(words, base + SLOTS + ((head + step) % slots), record);
      });
      Atomics.store(words, base + HEAD, (head + records.length) | 0);
      this.sent += records.length;
    }
    Atomics.add(words, base + BELL, 1);
    Atomics.notify(words, base + BELL);
    return written;
  }

  /** Resolves once the kernel drained after a refusal (it clears the lost
   * word and wakes its waiters), at once if it already has. */
  room() {
    const told = Atomics.load(this.words, this.base + LOST);
    if (told === 0) return Promise.resolve();
    const wait = Atomics.waitAsync(this.words, this.base + LOST, told);
    return wait.async ? wait.value : Promise.resolve();
  }
}

/** The keys the kernel holds down, kept true to the page's across a full
 * ring. A refused key batch is a loss: the kernel lets every key go at its
 * next drain, so the keys still down here are pressed again once it took
 * the loss (`retry`, run by `later`); a key refused going down is pressed
 * once there is room, or forgotten if it comes up first. */
export class Keys {
  constructor(ring, later) {
    this.ring = ring;
    this.later = later;
    this.held = new Set();
    this.downs = new Set();
  }

  push(code, down) {
    return this.ring.push(keyBytes(code, down).map((byte) => record(KEYBOARD, byte)));
  }

  /** A refused batch: everything held is to be pressed again. */
  lost() {
    for (const code of this.held) this.downs.add(code);
    this.held.clear();
    this.later();
  }

  press(code) {
    if (this.downs.has(code)) return;
    if (this.push(code, true)) this.held.add(code);
    else {
      this.downs.add(code);
      this.lost();
    }
  }

  release(code) {
    if (this.downs.delete(code) || !this.held.has(code)) return;
    this.held.delete(code);
    if (!this.push(code, false)) this.lost();
  }

  /** Press again what a loss let go, while there is room. A press
   * refused here is a loss too: the kernel lets go of the keys this pressed
   * again, so they are to be pressed once more. */
  retry() {
    for (const code of this.downs) {
      if (!this.push(code, true)) return this.lost();
      this.downs.delete(code);
      this.held.add(code);
    }
  }

  /** Let every key go (the page lost the focus). */
  letGo() {
    for (const code of this.held) this.push(code, false);
    this.held.clear();
    this.downs.clear();
  }
}

/** The page's keyboard and mouse, on `canvas`, for the screen `width` x
 * `height`; `news` is the kernel's `input_ring` announcement. */
export class Input {
  constructor(canvas, memory, news, width, height) {
    this.ring = new Ring(new Int32Array(memory.buffer), news.ring, news.slots);
    this.size = [width, height];
    // The buttons the kernel was last told of, the keys, and the wheel's
    // travel not yet a notch.
    this.buttons = 0;
    this.keys = new Keys(this.ring, () => this.later());
    this.wheelPx = 0;
    // Where the pointer was last sent, the button changes not yet sent,
    // whether a refused pointer waits, and whether a retry is due.
    this.at = [0, 0];
    this.edges = [];
    this.moved = true;
    this.retrying = false;
    this.stats = { keys: 0, packets: 0, lastSentMs: 0 };
    window.addEventListener("keydown", (event) => this.key(event, true));
    window.addEventListener("keyup", (event) => this.key(event, false));
    // A key or a button let go while the page had no focus never comes up.
    window.addEventListener("blur", () => this.letGo());
    const pointer = (event) => {
      event.preventDefault();
      this.pointer(event.offsetX, event.offsetY, buttonBits(event.buttons));
    };
    canvas.addEventListener("pointermove", pointer);
    canvas.addEventListener("pointerdown", (event) => {
      // The release comes here even when it happens off the canvas.
      canvas.setPointerCapture(event.pointerId);
      pointer(event);
    });
    canvas.addEventListener("pointerup", pointer);
    // A touch the browser takes for a pan, or a capture lost, never comes
    // up: the buttons go now.
    const cancel = () => this.pointer(...this.at, 0);
    canvas.addEventListener("pointercancel", cancel);
    canvas.addEventListener("lostpointercapture", (event) => {
      if (event.buttons === 0 && (this.buttons !== 0 || this.edges.length !== 0)) cancel();
    });
    canvas.addEventListener("contextmenu", (event) => event.preventDefault());
    canvas.addEventListener("wheel", (event) => this.wheel(event), { passive: false });
  }

  /** The wheel: its travel in pixels (a line is 40, a page 800), a notch
   * for each 100. */
  wheel(event) {
    event.preventDefault();
    const scale = [1, 40, 800][event.deltaMode] ?? 1;
    this.wheelPx += event.deltaY * scale;
    this.scroll();
  }

  /** Send the wheel's whole notches. A packet carries -8..7: a fling is
   * several, and what does not fit stays in the travel. */
  scroll() {
    const notches = Math.max(-8 * 16, Math.min(7 * 16, Math.trunc(this.wheelPx / 100)));
    if (notches === 0) return;
    const records = [];
    for (let left = notches; left !== 0; ) {
      const step = Math.max(-8, Math.min(7, left));
      records.push(...packet(this.buttons, step));
      left -= step;
    }
    if (this.send(records)) this.wheelPx -= notches * 100;
    else {
      // Refused: what waits is at most one packet's travel, so a backlog
      // does not scroll on long after the wheel stopped; it goes once the
      // kernel drained.
      this.wheelPx = Math.max(-800, Math.min(700, this.wheelPx));
      this.later();
    }
  }

  /** Let every held key and button go. */
  letGo() {
    this.keys.letGo();
    if (this.buttons !== 0 || this.edges.length !== 0) this.pointer(...this.at, 0);
  }

  key(event, down) {
    if (keyBytes(event.code, down) === null) return;
    event.preventDefault();
    this.stats.keys += 1;
    if (down) this.keys.press(event.code);
    else this.keys.release(event.code);
    this.stats.lastSentMs = performance.now();
  }

  /** Try what the full ring refused again once the kernel drained it: a
   * wait on the ring's lost word, which the kernel clears and wakes (no
   * timer, and no animation frame, which a hidden tab never runs). */
  later() {
    if (this.retrying) return;
    this.retrying = true;
    this.ring.room().then(() => {
      this.retrying = false;
      this.keys.retry();
      if (!this.moved) this.pointer(...this.at, this.edges.at(-1) ?? this.buttons);
      this.scroll();
    });
  }

  /** Move to `x, y` with `buttons` held: the move first, then the buttons,
   * so a press lands where the pointer is. */
  pointer(x, y, buttons) {
    this.at = [x, y];
    if (buttons !== (this.edges.at(-1) ?? this.buttons)) this.edges.push(buttons);
    // A click refused whole is kept as its two edges, not merged away; a
    // backlog keeps its last few.
    if (this.edges.length > 8) this.edges.splice(0, this.edges.length - 8);
    const records = [pointerRecord(x, y, ...this.size)];
    for (const edge of this.edges) records.push(...packet(edge, 0));
    this.moved = this.send(records);
    if (this.moved && this.edges.length !== 0) this.buttons = this.edges.at(-1);
    if (this.moved) this.edges = [];
    // The ring is full: the kernel lets keys go after a loss, not the
    // buttons, so the pointer and the button changes not yet sent go once
    // the kernel drained, where the pointer is then.
    else this.later();
  }

  /** Send `records`: whether they were written. */
  send(records) {
    this.stats.packets += 1;
    this.stats.lastSentMs = performance.now();
    return this.ring.push(records);
  }
}
