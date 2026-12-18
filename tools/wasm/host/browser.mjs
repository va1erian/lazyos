// Boot the WebAssembly kernel in a headless browser and drive it (stage WA3,
// `tools/wasm/browser.py` runs it): serve the page cross-origin isolated
// (COOP/COEP, which SharedArrayBuffer needs) from this repository, open it
// in Chrome or Edge over the DevTools protocol (`cdp.mjs`), and run a
// script of steps: wait for a console line, type, move and click through
// the browser's own input events (so the page's DOM handlers run), and
// take screenshots of the canvas. Every console line goes to `--log`; a
// JSON report of the steps and the page's counters to `--report`.
//
//   node browser.mjs --root <repo> --kernel <path> --volume <path>
//       --script <steps.json> --out <dir> --log <file> --report <file>
//       [--browser <exe>] [--scratch <dir>] [--no-sandbox] [--seconds N]
//
// Steps: {"wait_for": TEXT, "seconds": N}, {"settle": true},
// {"compare": NAME} (the canvas against the framebuffer), {"shot": NAME},
// {"move": [X, Y]}, {"click": [X, Y]}, {"type": TEXT}, {"key": CODE},
// {"wait": MS}.

import { createServer } from "node:http";
import { existsSync, readFileSync, statSync, writeFileSync, appendFileSync, mkdirSync } from "node:fs";
import { extname, isAbsolute, join, relative, resolve, sep } from "node:path";
import { tmpdir } from "node:os";
import { BROWSERS, launch } from "./cdp.mjs";
import { keyFor } from "./keys.mjs";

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

/** The browser to drive: `--browser`, else the first installed one. */
function browserBinary() {
  const given = value("--browser");
  if (given) return given;
  const found = (BROWSERS[process.platform] || []).find((path) => existsSync(path));
  if (!found) throw new Error("no Chrome or Edge found: pass --browser");
  return found;
}

/** Load `url` and run the script; returns the report. */
async function drive(page, url) {
  const lines = [];
  const waiters = [];
  page.on("Runtime.consoleAPICalled", (event) => {
    const text = event.args.map((arg) => (arg.value !== undefined ? String(arg.value) : arg.description || "")).join(" ");
    for (const line of text.split("\n")) {
      lines.push(line);
      appendFileSync(logPath, line + "\n");
      for (const waiter of waiters) waiter(line);
    }
  });
  page.on("Runtime.exceptionThrown", (event) => {
    const line = `WASM:PAGE:EXCEPTION:${event.exceptionDetails.text} ${event.exceptionDetails.exception?.description || ""}`;
    lines.push(line);
    appendFileSync(logPath, line.split("\n").join(" | ") + "\n");
  });
  await page.send("Runtime.enable");
  await page.send("Page.enable");
  await page.send("Emulation.setDeviceMetricsOverride", { width: WIDTH, height: HEIGHT, deviceScaleFactor: 1, mobile: false });
  // Every console line is caught from the start: the domains are on first.
  await page.send("Page.navigate", { url });
  const evaluate = async (expression) => {
    const result = await page.send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
    if (result.exceptionDetails) throw new Error(`${expression}: ${result.exceptionDetails.text}`);
    return result.result.value;
  };
  const waitFor = (text, limit) =>
    new Promise((done, fail) => {
      if (lines.some((line) => line.includes(text))) return done();
      const timer = setTimeout(() => fail(new Error(`no line with ${JSON.stringify(text)} in ${limit} s`)), limit * 1000);
      waiters.push((line) => {
        if (line.includes(text)) {
          clearTimeout(timer);
          done();
        }
      });
    });
  const mouse = (type, [x, y], extra = {}) =>
    page.send("Input.dispatchMouseEvent", { type, x, y, button: "none", buttons: 0, ...extra });
  const key = async (name) => {
    const { code, key, text, shift } = keyFor(name);
    const modifiers = shift ? 8 : 0;
    const send = (params) => page.send("Input.dispatchKeyEvent", params);
    if (shift) await send({ type: "rawKeyDown", code: "ShiftLeft", key: "Shift", modifiers });
    await send({ type: text ? "keyDown" : "rawKeyDown", code, key, text, modifiers });
    await send({ type: "keyUp", code, key, modifiers });
    if (shift) await send({ type: "keyUp", code: "ShiftLeft", key: "Shift" });
  };

  const report = { steps: [], shots: [], compares: [] };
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
      const shot = await page.send("Page.captureScreenshot", {
        format: "png",
        clip: { x: 0, y: 0, width: WIDTH, height: HEIGHT, scale: 1 },
      });
      const path = join(out, step.shot);
      writeFileSync(path, Buffer.from(shot.data, "base64"));
      report.shots.push(path);
    }
    if (step.move !== undefined) await mouse("mouseMoved", step.move);
    if (step.click !== undefined) {
      await mouse("mouseMoved", step.click);
      await mouse("mousePressed", step.click, { button: "left", buttons: 1, clickCount: 1 });
      await mouse("mouseReleased", step.click, { button: "left", buttons: 0, clickCount: 1 });
    }
    if (step.type !== undefined) for (const char of step.type) await key(char);
    if (step.key !== undefined) await key(step.key);
    if (step.wait !== undefined) await new Promise((done) => setTimeout(done, step.wait));
    report.steps.push({ step, ms: Date.now() - started });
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

async function main() {
  mkdirSync(out, { recursive: true });
  writeFileSync(logPath, "");
  const server = await serve();
  const { port } = server.address();
  // The launch has its own deadline: the run's timer below starts after it.
  const browser = await Promise.race([
    launch({ binary: browserBinary(), width: WIDTH, height: HEIGHT, scratch, sandbox }),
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
    Object.assign(report, await drive(browser.page, url));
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
