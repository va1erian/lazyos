// The kernel's framebuffer on a canvas (stage WA3, docs/arch-abstraction-plan.md
// 5.2 and 5.6): the kernel marks the rows it wrote and sets a word when
// damage waits (`kernel/src/platform/web/screen.rs`); the page waits on that
// word without blocking (`Atomics.waitAsync`), and on the next animation
// frame takes the marked rows and copies them, and only them, to the
// canvas. So the page draws at the display's refresh rate at most, and not
// at all while nothing changes: nothing polls.
//
// The framebuffer is the kernel's 32-bit B, G, R, x order; a canvas takes
// R, G, B, A, and `ImageData` refuses a view of shared memory, so each run
// of rows is converted into a private buffer first (the one copy 5.6
// counted), with every alpha byte opaque whatever the kernel left there.

/** Convert `count` pixels of B, G, R, x words at `from` to opaque R, G, B, A
 * words at `to` (both Uint32Array views, little-endian). */
export function bgrxToRgba(from, to, count) {
  for (let i = 0; i < count; i++) {
    const p = from[i];
    to[i] = 0xff000000 | ((p & 0xff) << 16) | (p & 0xff00) | ((p >>> 16) & 0xff);
  }
}

/**
 * Take the damage: clear `words[pending]`, then every map word at
 * `words[dirty..dirty + count]`, and return the marked rows (below
 * `height`) as runs `[first, end)`, in order. Atomic swaps only, so a row
 * the kernel marks meanwhile is either in this take or in the next.
 */
export function takeRuns(words, dirty, count, pending, height) {
  Atomics.store(words, pending, 0);
  const runs = [];
  let open = -1;
  for (let word = 0; word < count; word++) {
    const bits = Atomics.exchange(words, dirty + word, 0);
    for (let bit = 0; bit < 32; bit++) {
      const row = word * 32 + bit;
      const marked = row < height && (bits & (1 << bit)) !== 0;
      if (marked && open < 0) open = row;
      if (!marked && open >= 0) {
        runs.push([open, row]);
        open = -1;
      }
    }
  }
  if (open >= 0) runs.push([open, Math.min(count * 32, height)]);
  return runs;
}

/** Append `sample` to `list`, which keeps its last 512. */
export function keep(list, sample) {
  list.push(sample);
  if (list.length > 512) list.shift();
}

/** The screen of one run: `news` is the kernel's `screen` announcement. */
export class Screen {
  constructor(canvas, memory, news) {
    this.width = news.width;
    this.height = news.height;
    this.words = new Int32Array(memory.buffer);
    this.pixels = new Uint32Array(memory.buffer, news.base, this.width * this.height);
    this.dirty = news.dirty >>> 2;
    this.count = news.words;
    this.pending = news.pending >>> 2;
    canvas.width = this.width;
    canvas.height = this.height;
    this.context = canvas.getContext("2d", { alpha: false });
    // What the harness reads (`window.lazyos.screen`): frames drawn, rows
    // copied, each draw's cost (its copies and `putImageData`s), and the
    // time from the kernel's wake to the end of the draw it caused (the
    // wait for the animation frame included): the last 512 of each.
    this.stats = { frames: 0, rows: 0, drawMs: [], wakeMs: [] };
    this.wokeAt = null;
    // Called with the time each draw ended, its cost and its wake-to-draw
    // time (null without a wake): `page.mjs` times input with it, and a
    // measuring window keeps every draw (`perf.mjs`, WA5).
    this.onDrawn = () => {};
    this.waiters = [];
    // The whole screen once: what the kernel drew before the page looked.
    this.draw([[0, this.height]]);
    this.arm();
  }

  /** Wait for the kernel's next damage, without blocking the page. */
  arm() {
    const wait = Atomics.waitAsync(this.words, this.pending, 0);
    const woke = () => {
      this.wokeAt = performance.now();
      this.frame();
    };
    if (wait.async) wait.value.then(woke);
    else woke();
  }

  /** Draw on the next animation frame: one draw a frame at most. */
  frame() {
    requestAnimationFrame(() => {
      this.draw(takeRuns(this.words, this.dirty, this.count, this.pending, this.height));
      this.arm();
    });
  }

  /** Copy the rows of `runs` to the canvas. */
  draw(runs) {
    const started = performance.now();
    for (const [first, end] of runs) {
      const rows = end - first;
      const image = new ImageData(this.width, rows);
      const from = this.pixels.subarray(first * this.width, end * this.width);
      bgrxToRgba(from, new Uint32Array(image.data.buffer), rows * this.width);
      this.context.putImageData(image, 0, first);
      this.stats.rows += rows;
    }
    const ended = performance.now();
    this.stats.frames += 1;
    const wake = this.wokeAt === null ? null : ended - this.wokeAt;
    keep(this.stats.drawMs, ended - started);
    if (wake !== null) keep(this.stats.wakeMs, wake);
    this.wokeAt = null;
    this.onDrawn(ended, ended - started, wake);
    const waiters = this.waiters.splice(0);
    for (const resolve of waiters) resolve();
  }

  /**
   * The pixels where the canvas differs from the framebuffer, once the
   * screen settled: 0 when the page shows exactly what the kernel drew.
   * A writer marks its rows only after it wrote them, so a comparison
   * made while the kernel draws can differ with nothing pending yet: a
   * difference is looked at again on later frames (a few times) before
   * it is believed.
   */
  async differing() {
    const size = this.width * this.height;
    let differ = -1;
    for (let tries = 0; tries < 8; tries++) {
      await this.settled();
      const shown = new Uint32Array(this.context.getImageData(0, 0, this.width, this.height).data.buffer);
      const wanted = new Uint32Array(size);
      bgrxToRgba(this.pixels, wanted, size);
      differ = 0;
      for (let i = 0; i < size; i++) if (shown[i] !== wanted[i]) differ += 1;
      if (differ === 0) return 0;
      await new Promise((resolve) => requestAnimationFrame(resolve));
    }
    return differ;
  }

  /** Whether any row is marked in the damage map. */
  marked() {
    for (let word = 0; word < this.count; word++) {
      if (Atomics.load(this.words, this.dirty + word) !== 0) return true;
    }
    return false;
  }

  /** Resolves with true once no damage waits and the last of it is on
   * the canvas, or with false after `ms` of a screen that keeps changing
   * (an animation). */
  settled(ms = 5000) {
    const quiet = () => {
      if (Atomics.load(this.words, this.pending) !== 0) {
        return new Promise((resolve) => this.waiters.push(resolve)).then(quiet);
      }
      if (!this.marked()) return Promise.resolve(true);
      // A writer between its row marks and the pending word: it sets that
      // word next and wakes its waiters, so wait for that (then for the
      // frame that draws it, above), not on a timer.
      const wait = Atomics.waitAsync(this.words, this.pending, 0);
      return (wait.async ? wait.value : Promise.resolve()).then(quiet);
    };
    return Promise.race([quiet(), new Promise((resolve) => setTimeout(() => resolve(false), ms))]);
  }
}
