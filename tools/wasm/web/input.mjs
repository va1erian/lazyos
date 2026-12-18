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
  }

  /** Write `records` whole and ring the bell; nothing is written when they
   * do not fit, or while a loss the kernel has not taken waits (so nothing
   * passes it). Whether they were written. */
  push(records) {
    const { words, base, slots } = this;
    const head = Atomics.load(words, base + HEAD) >>> 0;
    const tail = Atomics.load(words, base + TAIL) >>> 0;
    const room = ((head - tail) >>> 0) + records.length <= slots;
    if (!room || Atomics.load(words, base + LOST) === LOSS) return false;
    records.forEach((record, step) => {
      Atomics.store(words, base + SLOTS + ((head + step) % slots), record);
    });
    Atomics.store(words, base + HEAD, (head + records.length) | 0);
    this.sent += records.length;
    Atomics.add(words, base + BELL, 1);
    Atomics.notify(words, base + BELL);
    return true;
  }

  /** Tell the kernel the page waits for room (it clears the word after its
   * next drain and wakes `room()`), unless a loss is told already. */
  wait() {
    Atomics.compareExchange(this.words, this.base + LOST, 0, WAITS);
    this.ring();
  }

  /** Tell the kernel input was lost: it lets every key go at its next drain
   * (a lost record may be a key's release). */
  lose() {
    Atomics.store(this.words, this.base + LOST, LOSS);
    this.ring();
  }

  ring() {
    Atomics.add(this.words, this.base + BELL, 1);
    Atomics.notify(this.words, this.base + BELL);
  }

  /** Resolves once the kernel drained after `wait` or `lose` (it clears the
   * word and wakes its waiters), at once if it already has. */
  room() {
    const told = Atomics.load(this.words, this.base + LOST);
    if (told === 0) return Promise.resolve();
    const wait = Atomics.waitAsync(this.words, this.base + LOST, told);
    return wait.async ? wait.value : Promise.resolve();
  }
}

/** Records the page holds while the ring is full: a stall of seconds. */
const OUTBOX_CAP = 4096;

/** All the page's input in one queue, in the order it happened: a batch
 * goes to the ring only after every batch before it, so nothing overtakes
 * what the full ring held back (a key typed after a refused click lands
 * after the click). What does not fit waits for the kernel's drain (a
 * wait on the lost word, no timer, and no animation frame, which a hidden
 * tab never runs). A pointer move replaces a move still waiting. Past
 * `cap` records the queue is dropped and the kernel told of a loss: the
 * only loss, after which it lets every key go, as the page forgets them. */
export class Outbox {
  constructor(ring, cap = OUTBOX_CAP) {
    this.ring = ring;
    this.cap = cap;
    this.queue = [];
    this.queued = 0;
    this.dropped = 0;
    this.retrying = false;
    // Called after a loss, to forget what the kernel let go.
    this.onLoss = () => {};
  }

  /** Queue `records` (a `move` replaces a move at the queue's end) and send
   * what fits. */
  send(records, move = false) {
    const last = this.queue.at(-1);
    if (move && last !== undefined && last.move) {
      this.queue.pop();
      this.queued -= last.records.length;
    }
    if (this.queued + records.length > this.cap) return this.overflow(records.length);
    this.queue.push({ records, move });
    this.queued += records.length;
    this.flush();
  }

  /** Write whole batches from the front while they fit; wait for the rest. */
  flush() {
    while (this.queue.length !== 0 && this.ring.push(this.queue[0].records)) {
      this.queued -= this.queue.shift().records.length;
    }
    if (this.queue.length === 0) return;
    this.ring.wait();
    this.later();
  }

  later() {
    if (this.retrying) return;
    this.retrying = true;
    this.ring.room().then(() => {
      this.retrying = false;
      this.flush();
    });
  }

  overflow(more) {
    this.dropped += this.queued + more;
    this.queue = [];
    this.queued = 0;
    this.ring.lose();
    this.onLoss();
  }
}

/** The page's keyboard and mouse, on `canvas`, for the screen `width` x
 * `height`; `news` is the kernel's `input_ring` announcement. */
export class Input {
  constructor(canvas, memory, news, width, height) {
    this.ring = new Ring(new Int32Array(memory.buffer), news.ring, news.slots);
    this.outbox = new Outbox(this.ring);
    this.size = [width, height];
    // The buttons and keys the kernel was sent, where the pointer was, and
    // the wheel's travel not yet a notch.
    this.buttons = 0;
    this.held = new Set();
    this.at = [0, 0];
    this.wheelPx = 0;
    // After a loss the kernel holds no key: neither does the page. The
    // buttons are sent again as they are.
    this.outbox.onLoss = () => {
      this.held.clear();
      this.outbox.send([pointerRecord(...this.at, ...this.size), ...packet(this.buttons, 0)]);
    };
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
      if (event.buttons === 0 && this.buttons !== 0) cancel();
    });
    canvas.addEventListener("contextmenu", (event) => event.preventDefault());
    canvas.addEventListener("wheel", (event) => this.wheel(event), { passive: false });
  }

  /** The wheel: its travel in pixels (a line is 40, a page 800), a notch
   * for each 100; a packet carries -8..7 notches, so a fling is several. */
  wheel(event) {
    event.preventDefault();
    const scale = [1, 40, 800][event.deltaMode] ?? 1;
    this.wheelPx += event.deltaY * scale;
    const notches = Math.max(-8 * 16, Math.min(7 * 16, Math.trunc(this.wheelPx / 100)));
    if (notches === 0) return;
    this.wheelPx -= notches * 100;
    const records = [];
    for (let left = notches; left !== 0; ) {
      const step = Math.max(-8, Math.min(7, left));
      records.push(...packet(this.buttons, step));
      left -= step;
    }
    this.send(records);
  }

  /** Let every held key and button go. */
  letGo() {
    for (const code of this.held) this.send(keyRecords(code, false));
    this.held.clear();
    if (this.buttons !== 0) this.pointer(...this.at, 0);
  }

  key(event, down) {
    const code = event.code;
    if (keyBytes(code, down) === null) return;
    event.preventDefault();
    this.stats.keys += 1;
    // A release of a key the kernel was never told down (pressed before a
    // loss) is not sent.
    if (!down && !this.held.delete(code)) return;
    if (down) this.held.add(code);
    this.send(keyRecords(code, down));
  }

  /** Move to `x, y` with `buttons` held: the move first, then the buttons,
   * so a press lands where the pointer is. */
  pointer(x, y, buttons) {
    this.at = [x, y];
    const records = [pointerRecord(x, y, ...this.size)];
    const move = buttons === this.buttons;
    if (!move) records.push(...packet(buttons, 0));
    this.buttons = buttons;
    this.send(records, move);
  }

  send(records, move = false) {
    this.stats.packets += 1;
    this.stats.lastSentMs = performance.now();
    this.outbox.send(records, move);
  }
}

/** The records of a key going down or up. */
const keyRecords = (code, down) => keyBytes(code, down).map((byte) => record(KEYBOARD, byte));
