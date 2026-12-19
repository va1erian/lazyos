// The machine is the page (stage WA3, docs/arch-abstraction-plan.md 5.2):
// the kernel and its programs on Workers (`../host/workers.mjs`, the same
// runner Node uses), the framebuffer on a canvas (`screen.mjs`), the
// keyboard and mouse through the input ring (`input.mjs`), and the console
// to the developer console and the log under the canvas.
//
// The query names the kernel module and the boot volume:
//   index.html?kernel=<url>&volume=<url>
// `window.lazyos` is what a harness reads: the console lines, the screen's
// and the input's counters, `settled()`, and how the run ended.

import { epochNs, errorText } from "../host/port.mjs";
import { PAGES, runKernel } from "../host/workers.mjs";
import { ok } from "./fetched.mjs";
import { Input } from "./input.mjs";
import { Perf } from "./perf.mjs";
import { keep, Screen } from "./screen.mjs";

const query = new URLSearchParams(location.search);
const canvas = document.getElementById("screen");
const logView = document.getElementById("log");
const lazyos = {
  lines: [],
  screen: null,
  input: null,
  outcome: null,
  // From the page sending an input to the end of the next draw (whatever
  // the damage was): the last 512, in milliseconds.
  inputToPixelMs: [],
  /** Resolves once the screen shows everything the kernel drew. */
  settled: () => (lazyos.screen ? lazyos.screen.settled() : Promise.resolve()),
  // The Workers alive and idle now, the most at once, the threads started.
  workers: () => null,
};
// A window of the page's samples a harness measures over (WA5).
lazyos.perf = new Perf(lazyos);
window.lazyos = lazyos;

/** Lines the page keeps, in `lazyos.lines` and on screen. */
const KEPT = 2000;
/** Whether the log view is due to be redrawn: it is laid out once a
 * frame, not once a line, so a chatty boot does not hold up the canvas. */
let queued = false;

function onLine(line) {
  lazyos.lines.push(line);
  if (lazyos.lines.length > KEPT) lazyos.lines.splice(0, lazyos.lines.length - KEPT);
  console.log(line);
  if (!queued) {
    queued = true;
    requestAnimationFrame(showLines);
  }
  return false;
}

function showLines() {
  logView.textContent = lazyos.lines.slice(-200).join("\n");
  logView.scrollTop = logView.scrollHeight;
  queued = false;
}

/** The machine's news: where the screen and the input ring are. */
function onNews(memory, news) {
  if (news.kind === "screen") {
    lazyos.screen = new Screen(canvas, memory, news);
    let measured = 0;
    lazyos.screen.onDrawn = (ended, cost, wake) => {
      lazyos.perf.drawn(ended, cost, wake);
      const sent = lazyos.input ? lazyos.input.stats.lastSentMs : 0;
      if (sent > measured) {
        measured = sent;
        keep(lazyos.inputToPixelMs, ended - sent);
        lazyos.perf.answered(ended - sent);
      }
    };
  } else if (news.kind === "input") {
    lazyos.input = new Input(canvas, memory, news, canvas.width, canvas.height);
  }
}

async function main() {
  const [module, volume] = await Promise.all([
    WebAssembly.compileStreaming(fetch(query.get("kernel")).then((response) => ok(response, "the kernel"))),
    fetch(query.get("volume")).then((response) => ok(response, "the boot volume").arrayBuffer()),
  ]);
  // On memory every Worker can read: the boot Worker copies it in.
  const ramdisk = new SharedArrayBuffer(volume.byteLength);
  new Uint8Array(ramdisk).set(new Uint8Array(volume));
  const memory = new WebAssembly.Memory({ initial: PAGES, maximum: PAGES, shared: true });
  const ran = await runKernel({
    module,
    memory,
    epoch: epochNs(),
    ramdisk,
    stallSeconds: null,
    onLine,
    onNews: (news) => onNews(memory, news),
    onCounts: (counts) => (lazyos.workers = counts),
  });
  lazyos.outcome = ran.outcome;
  onLine(`WASM:PAGE:END:${ran.outcome.op}:${String(ran.outcome.error || ran.outcome.code || "")}`);
}

if (!crossOriginIsolated) {
  onLine("WASM:PAGE:FAIL:not cross-origin isolated (serve with COOP/COEP)");
} else if (typeof Atomics.waitAsync !== "function") {
  // The screen waits for damage with it (`screen.mjs`).
  onLine("WASM:PAGE:FAIL:this browser has no Atomics.waitAsync");
} else {
  main().catch((error) => onLine(`WASM:PAGE:FAIL:${errorText(error)}`));
}
