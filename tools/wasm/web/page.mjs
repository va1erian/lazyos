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

import { epochNs } from "../host/port.mjs";
import { PAGES, runKernel } from "../host/workers.mjs";
import { Input } from "./input.mjs";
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
};
window.lazyos = lazyos;

function onLine(line) {
  lazyos.lines.push(line);
  console.log(line);
  logView.textContent += line + "\n";
  // The log keeps its tail: a long boot would make the page slow to lay out.
  if (logView.textContent.length > 200_000) logView.textContent = logView.textContent.slice(-100_000);
  logView.scrollTop = logView.scrollHeight;
  return false;
}

/** The machine's news: where the screen and the input ring are. */
function onNews(memory, news) {
  if (news.kind === "screen") {
    lazyos.screen = new Screen(canvas, memory, news);
    let measured = 0;
    lazyos.screen.onDrawn = (ended) => {
      const sent = lazyos.input ? lazyos.input.stats.lastSentMs : 0;
      if (sent > measured) {
        measured = sent;
        keep(lazyos.inputToPixelMs, ended - sent);
      }
    };
  } else if (news.kind === "input") {
    lazyos.input = new Input(canvas, memory, news, canvas.width, canvas.height);
  }
}

async function main() {
  const [module, volume] = await Promise.all([
    WebAssembly.compileStreaming(fetch(query.get("kernel"))),
    fetch(query.get("volume")).then((response) => response.arrayBuffer()),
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
  });
  lazyos.outcome = ran.outcome;
  onLine(`WASM:PAGE:END:${ran.outcome.op}:${String(ran.outcome.error || ran.outcome.code || "")}`);
}

if (!crossOriginIsolated) {
  onLine("WASM:PAGE:FAIL:not cross-origin isolated (serve with COOP/COEP)");
} else {
  main().catch((error) => onLine(`WASM:PAGE:FAIL:${String((error && error.stack) || error)}`));
}
