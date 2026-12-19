// A window of the page's samples that a harness measures over (stage WA5,
// `tools/wasm/perf.py`): `begin()` empties the screen's and the input's
// rings, and `end()` returns what they gathered since. The rings keep 512
// samples each, so a window is shorter than 512 draws.
//
// What the samples are: `drawnAt`, when each draw of the canvas ended (the
// differences are the page's frame times); `drawMs`, what each draw cost;
// `wakeMs`, from the kernel's damage to the end of the draw it caused;
// `inputToPixelMs`, from an input sent to the end of the next draw, which
// is not always the draw that input caused (`page.mjs`).

/** Empty `list` in place: the screen and the page hold these arrays. */
const empty = (list) => list.splice(0, list.length);

export class Perf {
  constructor(lazyos) {
    this.lazyos = lazyos;
    this.since = null;
    this.base = { frames: 0, rows: 0, packets: 0 };
  }

  /** Start a window; returns its start, in `performance.now()` time. */
  begin() {
    const { screen, input, inputToPixelMs } = this.lazyos;
    empty(inputToPixelMs);
    if (screen) for (const list of [screen.stats.drawMs, screen.stats.wakeMs, screen.stats.drawnAt]) empty(list);
    this.base = {
      frames: screen ? screen.stats.frames : 0,
      rows: screen ? screen.stats.rows : 0,
      packets: input ? input.stats.packets : 0,
    };
    this.since = performance.now();
    return this.since;
  }

  /** What the window gathered: its samples and the counts since `begin`. */
  end() {
    const { screen, input, inputToPixelMs } = this.lazyos;
    const stats = screen ? screen.stats : { frames: 0, rows: 0, drawMs: [], wakeMs: [], drawnAt: [] };
    return {
      since: this.since,
      until: performance.now(),
      frames: stats.frames - this.base.frames,
      rows: stats.rows - this.base.rows,
      inputs: (input ? input.stats.packets : 0) - this.base.packets,
      drawnAt: [...stats.drawnAt],
      drawMs: [...stats.drawMs],
      wakeMs: [...stats.wakeMs],
      inputToPixelMs: [...inputToPixelMs],
    };
  }
}
