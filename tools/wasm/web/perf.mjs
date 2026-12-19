// A window of the page's samples that a harness measures over (stage WA5,
// `tools/wasm/perf.py`): `begin()` opens it, and from then on every canvas
// draw and every input answered is kept, not only the last 512 the
// screen's rings hold (a headless browser draws more than once per move);
// `end()` closes it and returns what it gathered. A window left open keeps
// at most `CAP` samples of each kind.
//
// What the samples are: `drawnAt`, when each draw of the canvas ended (the
// differences are the page's frame times); `drawMs`, what each draw cost;
// `wakeMs`, from the kernel's damage to the end of the draw it caused;
// `inputToPixelMs`, from an input sent to the end of the next draw, which
// is not always the draw that input caused (`page.mjs`).

export const CAP = 100_000;

const fresh = () => ({ drawnAt: [], drawMs: [], wakeMs: [], inputToPixelMs: [] });

/** Append `sample` to `list` while it holds fewer than `CAP`. */
const add = (list, sample) => {
  if (list.length < CAP) list.push(sample);
};

export class Perf {
  constructor(lazyos) {
    this.lazyos = lazyos;
    this.window = null;
    this.since = null;
    this.base = { frames: 0, rows: 0, packets: 0 };
  }

  /** A draw ended at `ended`, cost `cost` ms, `wake` ms after its damage
   * (null: none); kept while a window is open. */
  drawn(ended, cost, wake) {
    if (this.window === null) return;
    add(this.window.drawnAt, ended);
    add(this.window.drawMs, cost);
    if (wake !== null) add(this.window.wakeMs, wake);
  }

  /** An input was answered by a draw `ms` after it was sent. */
  answered(ms) {
    if (this.window !== null) add(this.window.inputToPixelMs, ms);
  }

  /** Open a window; returns its start, in `performance.now()` time. */
  begin() {
    const { screen, input } = this.lazyos;
    this.window = fresh();
    this.base = {
      frames: screen ? screen.stats.frames : 0,
      rows: screen ? screen.stats.rows : 0,
      packets: input ? input.stats.packets : 0,
    };
    this.since = performance.now();
    return this.since;
  }

  /** Close the window: its samples and the counts since `begin`. */
  end() {
    const { screen, input } = this.lazyos;
    const samples = this.window || fresh();
    this.window = null;
    return {
      since: this.since,
      until: performance.now(),
      frames: (screen ? screen.stats.frames : 0) - this.base.frames,
      rows: (screen ? screen.stats.rows : 0) - this.base.rows,
      inputs: (input ? input.stats.packets : 0) - this.base.packets,
      ...samples,
    };
  }
}
