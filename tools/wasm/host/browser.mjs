// Boot the WebAssembly kernel in a headless browser and drive it (stage WA3,
// `tools/wasm/browser.py` runs it): serve the page cross-origin isolated
// (COOP/COEP, which SharedArrayBuffer needs) from this repository, open it
// in Chrome or Edge over the DevTools protocol (`cdp.mjs`) or in Firefox
// over WebDriver BiDi (`bidi.mjs`), and run a
// script of steps: wait for a console line, type, move and click through
// the browser's own input events (so the page's DOM handlers run), and
// take screenshots of the canvas. Every console line goes to `--log`; a
// JSON report of the steps and the page's counters to `--report`.
//
//   node browser.mjs --root <repo> --kernel <path> --volume <path>
//       --script <steps.json> --out <dir> --log <file> --report <file>
//       [--kind chrome|edge|firefox] [--browser <exe>] [--scratch <dir>]
//       [--no-sandbox] [--seconds N]
//
// Steps: {"wait_for": TEXT, "seconds": N}, {"settle": true},
// {"compare": NAME} (the canvas against the framebuffer), {"shot": NAME},
// {"move": [X, Y]}, {"click": [X, Y]}, {"type": TEXT}, {"key": CODE},
// {"wait": MS}, and by name (`pointer.mjs`, the guest's `UI:` lines):
// {"move_to": TARGET} and {"click_at": TARGET, "until": TEXT,
// "retries": N} (the click again while no new line holds TEXT), each
// waiting `seconds` for the name. The measures of stage WA5
// (`tools/wasm/perf.py`): {"drag": TARGET, "frames", "interval",
// "amplitude", "period"} (`drag.mjs`) and {"memory": NAME} (the browser's
// processes, `memory.mjs`, and the page's Workers).

import { createServer } from "node:http";
import { existsSync, readFileSync, statSync, writeFileSync, appendFileSync, mkdirSync } from "node:fs";
import { extname, isAbsolute, join, relative, resolve, sep } from "node:path";
import { tmpdir } from "node:os";
import { launch as launchChrome } from "./cdp.mjs";
import { launch as launchFirefox } from "./bidi.mjs";
import { holds } from "./lines.mjs";
import { rectOf, resolve as resolveTarget } from "./pointer.mjs";
import { drag } from "./drag.mjs";
import { sample as memorySample } from "./memory.mjs";

const args = process.argv.slice(2);
const value = (name, fallback) => {
  const at = args.indexOf(name);
  return at >= 0 ? args[at + 1] : fallback;
};
const root = resolve(value("--root", "."));
const kernel = resolve(value("--kernel"));
const volume = resolve(value("--volume"));
// The page fetches them by their path under the root it is served from.
for (const path of [kernel, volume]) {
  const rel = relative(root, path);
  if (rel.startsWith("..") || isAbsolute(rel)) throw new Error(`${path} is not under --root ${root}`);
}
const steps = JSON.parse(readFileSync(value("--script"), "utf8"));
const out = resolve(value("--out"));
const logPath = resolve(value("--log"));
const reportPath = resolve(value("--report"));
const scratch = resolve(value("--scratch", tmpdir()));
const seconds = Number(value("--seconds", 600));
const sandbox = !args.includes("--no-sandbox");
const kind = value("--kind", "chrome");
if (!(kind in { chrome: 1, edge: 1, firefox: 1 })) throw new Error(`--kind ${kind}: chrome, edge or firefox`);
const WIDTH = 1024;
const HEIGHT = 768;

/** What the server hands out, relative to `root`: the page, the host, and
 * the two files of this run. Anything else is refused. */
const PREFIXES = ["tools/wasm/web/", "tools/wasm/host/"];
const MIME = {
  ".html": "text/html; charset=utf-8",
  ".mjs": "text/javascript; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".wasm": "application/wasm",
  ".img": "application/octet-stream",
};

/** The file a request path names, or null when it is not one we serve. */
function servable(urlPath) {
  let wanted;
  try {
    wanted = resolve(root, "." + decodeURIComponent(urlPath));
  } catch {
    return null; // not a path at all
  }
  if (wanted === kernel || wanted === volume) return wanted;
  const rel = relative(root, wanted).split(sep).join("/");
  if (rel.startsWith("..") || !PREFIXES.some((prefix) => rel.startsWith(prefix))) return null;
  return existsSync(wanted) && statSync(wanted).isFile() ? wanted : null;
}

function serve() {
  const server = createServer((request, response) => {
    const path = servable(new URL(request.url, "http://localhost").pathname);
    if (path === null) {
      response.writeHead(404).end();
      return;
    }
    response.writeHead(200, {
      "Content-Type": MIME[extname(path)] || "application/octet-stream",
      "Cross-Origin-Opener-Policy": "same-origin",
      "Cross-Origin-Embedder-Policy": "require-corp",
      "Cross-Origin-Resource-Policy": "same-origin",
      "Cache-Control": "no-store",
    });
    response.end(readFileSync(path));
  });
  return new Promise((done) => server.listen(0, "127.0.0.1", () => done(server)));
}

const urlOf = (path) => "/" + relative(root, path).split(sep).join("/");

/** Where each browser is commonly installed, per platform; `chrome` (the
 * default) takes an Edge when no Chrome is found, as before. */
const BROWSERS = {
  chrome: {
    win32: [
      "C:/Program Files/Google/Chrome/Application/chrome.exe",
      "C:/Program Files (x86)/Google/Chrome/Application/chrome.exe",
    ],
    linux: ["/usr/bin/google-chrome", "/usr/bin/google-chrome-stable", "/usr/bin/chromium", "/usr/bin/chromium-browser"],
    darwin: ["/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"],
  },
  edge: {
    win32: [
      "C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe",
      "C:/Program Files/Microsoft/Edge/Application/msedge.exe",
    ],
    linux: ["/usr/bin/microsoft-edge", "/usr/bin/microsoft-edge-stable"],
    darwin: ["/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge"],
  },
  firefox: {
    win32: ["C:/Program Files/Mozilla Firefox/firefox.exe", "C:/Program Files (x86)/Mozilla Firefox/firefox.exe"],
    linux: ["/usr/bin/firefox", "/usr/lib/firefox/firefox", "/snap/bin/firefox"],
    darwin: ["/Applications/Firefox.app/Contents/MacOS/firefox"],
  },
};

/** The browser to drive: `--browser`, else the first installed one of
 * its kind. */
function browserBinary() {
  const given = value("--browser");
  if (given) return given;
  const kinds = kind === "chrome" ? ["chrome", "edge"] : [kind];
  const found = kinds.flatMap((name) => BROWSERS[name][process.platform] || []).find((path) => existsSync(path));
  if (!found) throw new Error(`no ${kind} found: pass --browser`);
  return found;
}

/** Start the browser: Firefox over WebDriver BiDi, the others over the
 * DevTools protocol; both give a page of the same methods. */
function launch(options) {
  return kind === "firefox" ? launchFirefox(options) : launchChrome(options);
}

/** Load `url` in `browser`'s page and run the script; returns the report. */
async function drive(browser, url) {
  const page = browser.page;
  const lines = [];
  // When each of `lines` came (ms since the watch began).
  const seenAt = [];
  const waiters = [];
  // When each line a step waits for was first seen (ms since the watch
  // began), so a judge can time one line against another.
  const opened = Date.now();
  const marks = {};
  const awaited = steps.flatMap((step) => [step.wait_for, step.until]).filter((text) => text !== undefined);
  const onLine = (text) => {
    for (const line of text.split("\n")) {
      for (const wanted of awaited) {
        if (marks[wanted] === undefined && line.includes(wanted)) marks[wanted] = Date.now() - opened;
      }
      lines.push(line);
      seenAt.push(Date.now() - opened);
      appendFileSync(logPath, line + "\n");
      for (const waiter of waiters) waiter(line);
    }
  };
  const onError = (text) => {
    const line = `WASM:PAGE:EXCEPTION:${text}`;
    lines.push(line);
    seenAt.push(Date.now() - opened);
    appendFileSync(logPath, line.split("\n").join(" | ") + "\n");
  };
  // Every console line is caught from the start: the watch is on first.
  await page.watch(onLine, onError);
  appendFileSync(logPath, `WASM:BROWSER:VERSION:${page.version}\n`);
  await page.open(url, WIDTH, HEIGHT);
  const evaluate = (expression) => page.evaluate(expression);
  const waitFor = (text, limit) =>
    new Promise((done, fail) => {
      if (lines.some((line) => holds(line, text))) return done();
      const timer = setTimeout(() => fail(new Error(`no line with ${JSON.stringify(text)} in ${limit} s`)), limit * 1000);
      waiters.push((line) => {
        if (holds(line, text)) {
          clearTimeout(timer);
          done();
        }
      });
    });

  // Where a named target is, once the guest printed it.
  const pointAt = async (target, limit) => {
    const deadline = Date.now() + limit * 1000;
    for (;;) {
      const pixel = resolveTarget(target, lines);
      if (pixel !== null) return pixel;
      if (Date.now() > deadline) throw new Error(`no UI: line for ${JSON.stringify(target)} in ${limit} s`);
      await new Promise((done) => setTimeout(done, 100));
    }
  };
  // A click, again while no line after it holds `until` (a click the guest
  // was not ready for), up to `retries` more times.
  const clickUntil = async (pixel, until, retries, limit) => {
    for (let attempt = 0; ; attempt++) {
      const before = lines.length;
      await page.click(pixel);
      if (until === undefined) return;
      const seen = () => lines.slice(before).some((line) => line.includes(until));
      const deadline = Date.now() + limit * 1000;
      while (!seen() && Date.now() < deadline) await new Promise((done) => setTimeout(done, 100));
      if (seen()) return;
      if (attempt >= retries) throw new Error(`no line with ${JSON.stringify(until)} after the click`);
    }
  };

  const report = { browser: page.version, steps: [], shots: [], compares: [], marks, drags: [], memory: [] };
  // Whether the page has what it needs: shared memory (COOP/COEP) and
  // `Atomics.waitAsync`. The page refuses to run without them; this says
  // which, in the log, for every browser.
  const isolated = await waitForPage(evaluate);
  report.isolated = isolated;
  appendFileSync(logPath, `WASM:BROWSER:ISOLATED:${isolated}\n`);
  for (const step of steps) {
    const started = Date.now();
    if (step.wait_for !== undefined) await waitFor(step.wait_for, step.seconds || seconds);
    if (step.settle) await evaluate("window.lazyos.settled()");
    // Whether the canvas is the framebuffer, pixel for pixel.
    if (step.compare !== undefined) {
      const differ = await evaluate("window.lazyos.screen.differing()");
      report.compares.push({ name: step.compare, differ });
      appendFileSync(logPath, `WASM:PAGE:COMPARE:${step.compare}:differ=${differ}\n`);
    }
    if (step.shot !== undefined) {
      await evaluate("window.lazyos.settled()");
      const path = join(out, step.shot);
      writeFileSync(path, await page.screenshot(WIDTH, HEIGHT));
      report.shots.push(path);
    }
    if (step.move_to !== undefined) await page.move(await pointAt(step.move_to, step.seconds || 60));
    if (step.click_at !== undefined) {
      const pixel = await pointAt(step.click_at, step.seconds || 60);
      await clickUntil(pixel, step.until, step.retries || 0, step.seconds || 60);
    }
    if (step.drag !== undefined) {
      const from = await pointAt(step.drag, step.seconds || 60);
      const before = lines.length;
      // Where the dragged thing was (`UI:RECT`), to tell it moved.
      const rectBefore = step.drag.target !== undefined ? rectOf(lines, String(step.drag.target)) : null;
      const moved = await drag(page, evaluate, from, step);
      // From the press, on the page's clock, as the lines' times are.
      const dragged = { startedAt: moved.pressedAt - opened, rectBefore, ...moved };
      // The compositor's lines meanwhile (its `XUID:COMPOSE` costs, the
      // window's new `UI:RECT`), with when each came.
      dragged.lines = lines
        .map((line, at) => ({ line, at: seenAt[at] }))
        .slice(before)
        .filter(({ line }) => line.includes("XUID:COMPOSE") || line.includes("UI:RECT"));
      dragged.at = Date.now() - opened;
      report.drags.push(dragged);
    }
    if (step.memory !== undefined) {
      const workers = await evaluate("window.lazyos.workers()");
      const os = await memorySample(browser.pid, browser.profile);
      report.memory.push({ name: step.memory, at: Date.now() - opened, workers, os });
    }
    if (step.move !== undefined) await page.move(step.move);
    if (step.click !== undefined) await page.click(step.click);
    if (step.type !== undefined) for (const char of step.type) await page.key(char);
    if (step.key !== undefined) await page.key(step.key);
    if (step.wait !== undefined) await new Promise((done) => setTimeout(done, step.wait));
    report.steps.push({ step, at: started - opened, ms: Date.now() - started });
  }
  report.page = await evaluate(`(() => {
    const l = window.lazyos;
    return {
      outcome: l.outcome,
      screen: l.screen ? l.screen.stats : null,
      input: l.input ? { ...l.input.stats, sent: l.input.ring.sent, dropped: l.input.outbox.dropped } : null,
      inputToPixelMs: l.inputToPixelMs,
    };
  })()`);
  return report;
}

/** `crossOriginIsolated` once the page's document is up (a navigation
 * that has not committed yet answers for `about:blank`). */
async function waitForPage(evaluate) {
  const deadline = Date.now() + 60_000;
  for (;;) {
    const state = await evaluate("({ href: location.href, isolated: globalThis.crossOriginIsolated === true, lazyos: Boolean(window.lazyos) })").catch(() => null);
    if (state && state.lazyos) return state.isolated;
    if (Date.now() > deadline) throw new Error("the page never loaded");
    await new Promise((done) => setTimeout(done, 100));
  }
}

async function main() {
  mkdirSync(out, { recursive: true });
  writeFileSync(logPath, "");
  const server = await serve();
  const { port } = server.address();
  // The launch has its own deadline: the run's timer below starts after it.
  const browser = await Promise.race([
    // A browser not found fails here too, into the log.
    Promise.resolve().then(() => launch({ binary: browserBinary(), width: WIDTH, height: HEIGHT, scratch, sandbox })),
    new Promise((_, reject) => setTimeout(() => reject(new Error("the browser did not answer in 120 s")), 120_000).unref()),
  ]).catch((error) => {
    appendFileSync(logPath, `WASM:BROWSER:FAIL:${String(error.message || error)}\n`);
    process.exit(1);
  });
  const report = { ok: false };
  const overall = setTimeout(() => {
    appendFileSync(logPath, `WASM:BROWSER:TIMEOUT:${seconds}\n`);
    browser.close().finally(() => process.exit(1));
  }, seconds * 1000 + 60_000);
  try {
    const query = new URLSearchParams({ kernel: urlOf(kernel), volume: urlOf(volume) });
    const url = `http://127.0.0.1:${port}/tools/wasm/web/index.html?${query}`;
    Object.assign(report, await drive(browser, url));
    report.ok = true;
  } catch (error) {
    report.error = String((error && error.stack) || error);
    appendFileSync(logPath, `WASM:BROWSER:FAIL:${report.error.split("\n").join(" | ")}\n`);
  } finally {
    clearTimeout(overall);
    await browser.close();
    server.close();
  }
  writeFileSync(reportPath, JSON.stringify(report, null, 2));
  appendFileSync(logPath, `WASM:BROWSER:END:${report.ok ? "ok" : "fail"}\n`);
}

await main();
