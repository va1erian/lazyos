// A window dragged by its title bar for the frame-time measure (stage WA5,
// `tools/wasm/perf.py`): the left button goes down on the title, the
// pointer moves `frames` times, one move every `interval` ms, along a
// path that goes back and forth (so every move moves the window, however
// long the drag), and the button comes up. The page's samples over the
// drag (`web/perf.mjs`) are its result.

/** `t` on a triangle wave of period 1, from 0 up to 1 and back. */
export function triangle(t) {
  const phase = t - Math.floor(t);
  return phase < 0.5 ? 2 * phase : 2 - 2 * phase;
}

/** The pointer's pixels for a drag from `from`: `frames` points, left by
 * up to `amplitude[0]` and down by up to `amplitude[1]`, `period` moves
 * out and back horizontally (twice that vertically). */
export function path(from, frames, amplitude, period) {
  const points = [];
  for (let i = 1; i <= frames; i++) {
    points.push([
      from[0] - Math.round(amplitude[0] * triangle(i / period)),
      from[1] + Math.round(amplitude[1] * triangle(i / (2 * period))),
    ]);
  }
  return points;
}

/** Checks a drag step's numbers. */
export function check(step) {
  const { frames, interval, amplitude, period } = step;
  const whole = (n, low, high) => Number.isInteger(n) && n >= low && n <= high;
  if (!whole(frames, 2, 5000) || !whole(interval, 1, 1000) || !whole(period, 2, 10_000)) {
    throw new Error(`drag: frames 2..5000, interval 1..1000 ms, period 2.. moves: ${JSON.stringify(step)}`);
  }
  if (!(Array.isArray(amplitude) && amplitude.length === 2 && amplitude.every((n) => whole(n, 0, 2000)))) {
    throw new Error(`drag: amplitude is [dx, dy] pixels: ${JSON.stringify(step)}`);
  }
}

const sleep = (ms) => new Promise((done) => setTimeout(done, ms));

/** Drag from pixel `from` on `page` (`cdp.mjs` or `bidi.mjs`); `evaluate`
 * runs in the page. Resolves with the page's samples and the moves'. */
export async function drag(page, evaluate, from, step) {
  check(step);
  const points = path(from, step.frames, step.amplitude, step.period);
  await page.move(from);
  await evaluate("window.lazyos.settled()");
  await evaluate("window.lazyos.perf.begin()");
  await page.down(from);
  // How late each move left against its schedule (the driver's own lag).
  const lateMs = [];
  const started = Date.now();
  // The button comes up where the pointer is, whatever stopped the moves.
  let at = from;
  let failure = null;
  try {
    for (let i = 0; i < points.length; i++) {
      const due = started + (i + 1) * step.interval;
      const wait = due - Date.now();
      if (wait > 0) await sleep(wait);
      lateMs.push(Math.max(0, Date.now() - due));
      await page.drag(points[i]);
      at = points[i];
    }
  } catch (error) {
    failure = error;
  }
  // A release that fails after a failed move must not hide why the moves
  // stopped.
  try {
    await page.up(at);
  } catch (error) {
    if (failure === null) throw error;
  }
  if (failure !== null) throw failure;
  const end = points[points.length - 1];
  const sentMs = Date.now() - started;
  await evaluate("window.lazyos.settled()");
  const samples = await evaluate("window.lazyos.perf.end()");
  // `pressedAt` (epoch ms) is when the button went down: the drag's start.
  return { from, to: end, moves: points.length, pressedAt: started, sentMs, lateMs, ...samples };
}
