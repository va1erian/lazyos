// Drive the `/try/` bundle in a headless browser for stage WA5's comparison
// (`tools/wasm/try_perf.py` runs it). The bundle is QEMU on WebAssembly
// booting the x86-64 desktop image (PR #1064), the asset `pages.yml` pins.
// This serves an unpacked copy of it on 127.0.0.1 only, cross-origin
// isolated (COOP/COEP, as its nginx and its service worker do), and opens
// it in Chrome over the DevTools protocol or in Firefox over WebDriver BiDi.
// The measures are the native page's (`browser.mjs`) as far as they apply.
//
//   node try_page.mjs --bundle <dir> --script <steps.json> --out <dir>
//       --log <file> --report <file> [--kind chrome|firefox]
//       [--browser <exe>] [--scratch <dir>] [--seconds N]
//
// The page has no console lines of its own: the guest's serial port goes to
// a terminal in it, whose finished lines are read every 100 ms
// (`serial_lines.mjs`); the read that first returns a line gives its time.
// The pointer is the emulator's
// relative mouse (`window.lazy.push`, the page's own input ring); it is
// first pushed into the top-left corner, so later moves land on pixels.
//
// Steps: {"wait_for": TEXT, "seconds": N}, {"wait": MS}, {"move": [X, Y]},
// {"shot": NAME} (the canvas, as PNG), {"memory": NAME} (`memory.mjs`),
// {"click": [X, Y], "until": TEXT, "seconds": N, "retries": N},
// {"double_click": [X, Y],
// ...the same}, and {"drag": [X, Y], "frames", "interval", "amplitude",
// "period"} (the path of `drag.mjs`).

import { readFileSync, writeFileSync, appendFileSync, mkdirSync } from "node:fs";
import { resolve } from "node:path";
import { tmpdir } from "node:os";
import { launch as launchChrome } from "./cdp.mjs";
import { launch as launchFirefox } from "./bidi.mjs";
import { findBrowser } from "./browsers.mjs";
import { check as checkDrag, path as dragPath } from "./drag.mjs";
import { sample as memorySample } from "./memory.mjs";
import { preloadSource } from "./serial_lines.mjs";
import { serve } from "./bundle_server.mjs";

const args = process.argv.slice(2);
const value = (name, fallback) => {
  const at = args.indexOf(name);
  return at >= 0 ? args[at + 1] : fallback;
};
const bundle = resolve(value("--bundle"));
const steps = JSON.parse(readFileSync(value("--script"), "utf8"));
const out = resolve(value("--out"));
const logPath = resolve(value("--log"));
const reportPath = resolve(value("--report"));
const scratch = resolve(value("--scratch", tmpdir()));
const seconds = Number(value("--seconds", 900));
const kind = value("--kind", "chrome");
if (!(kind in { chrome: 1, firefox: 1 })) throw new Error(`--kind ${kind}: chrome or firefox`);
// The page's canvas is 1280 wide in a 1280-pixel column with 12 pixels of
// padding: a wider window draws it at its own size.
const WIDTH = 1320;
const HEIGHT = 900;
// The emulator's input ring (the page's `fb.js`): a relative move and a
// button.
const EV_REL = 2;
const EV_BTN = 3;

const sleep = (ms) => new Promise((done) => setTimeout(done, ms));

/** Run the script on the page, filling `report` as it goes (so a run that
 * fails keeps what it saw). */
async function drive(browser, url, report) {
  const { page } = browser;
  const seen = [];
  // What the page threw: kept for the report, not fatal (the emulator can
  // go on without a thread it failed to start; the steps say if it did).
  const errors = [];
  Object.assign(report, { browser: page.version, clicks: [], shots: [], memory: [], drags: [], seen, errors });
  const evaluate = (expression) => page.evaluate(expression);
  // The page's own console (the emulator's warnings), for the record.
  const consoleLines = [];
  report.console = consoleLines;
  await page.watch(
    (text) => consoleLines.length < 2000 && consoleLines.push(String(text).slice(0, 500)),
    (text) => errors.push(text),
  );
  await page.preload(preloadSource());
  const opened = Date.now();
  await page.open(url, WIDTH, HEIGHT);
  const now = () => Date.now() - opened;
  // The serial lines are read every 100 ms for the whole run, whatever the
  // steps do, so a line's time is when it came (to 100 ms and a read).
  let reading = Promise.resolve();
  let readError = null;
  let row = 0;
  let answered = false;
  let failedReads = 0;
  const readOnce = async () => {
    // A read the page could not answer (it is loading) is tried again; once
    // it has answered, 50 failures in a row (5 s) end the run with the cause.
    let got;
    try {
      got = await evaluate(`window.__lazySerial ? window.__lazySerial(${row}) : null`);
      failedReads = 0;
    } catch (error) {
      if (answered && ++failedReads >= 50) throw new Error(`the serial reader keeps failing: ${error.message}`);
      return;
    }
    if (got === null || typeof got !== "object") return;
    answered = true;
    if (got.error) throw new Error(String(got.error));
    if (!Array.isArray(got.lines) || !Number.isInteger(got.next) || got.next < row) {
      throw new Error("the page's serial reader answered nonsense");
    }
    const at = now();
    for (const line of got.lines) {
      appendFileSync(logPath, `${String(line)}\n`);
      seen.push({ line: String(line), at });
    }
    row = got.next;
  };
  const read = () => {
    reading = reading.then(readOnce).catch((error) => {
      readError = readError || error;
    });
    return reading;
  };
  let running = true;
  const pump = (async () => {
    while (running) {
      await read();
      await sleep(100);
    }
  })();
  const waitFor = async (text, limitS, from = 0) => {
    const deadline = Date.now() + limitS * 1000;
    for (;;) {
      const hit = seen.slice(from).find(({ line }) => line.includes(text));
      if (hit) return hit;
      if (readError) throw readError;
      if (Date.now() > deadline) throw new Error(`no "${text}" in ${limitS} s`);
      await sleep(100);
    }
  };
  const push = (type, a, b) => evaluate(`window.lazy.push(${type}, ${a | 0}, ${b | 0})`);
  // The guest pointer, once pushed into the corner (each push 25 ms apart:
  // the emulator adds up the moves it has not taken yet).
  let pointer = null;
  const moveTo = async ([x, y]) => {
    if (pointer === null) {
      for (let i = 0; i < 24; i++) {
        await push(EV_REL, -100, -100);
        await sleep(25);
      }
      await sleep(300);
      pointer = [0, 0];
    }
    await push(EV_REL, x - pointer[0], y - pointer[1]);
    pointer = [x, y];
    // A press in the same emulator poll as the move can land first.
    await sleep(300);
  };
  const press = async () => {
    await push(EV_BTN, 0, 1);
    await sleep(50);
    await push(EV_BTN, 0, 0);
  };
  // One record a click step: its first press (the time a launch counts
  // from, as the native page's does) and how many it took.
  const clickUntil = async (step, twice) => {
    const at = step.double_click || step.click;
    const record = { at, until: step.until, clickedAt: null, tries: 0 };
    report.clicks.push(record);
    for (let tries = 0; ; tries++) {
      const from = seen.length;
      await moveTo(at);
      if (record.clickedAt === null) record.clickedAt = now();
      record.tries = tries + 1;
      await press();
      if (twice) {
        await sleep(120);
        await press();
      }
      if (step.until === undefined) return;
      try {
        await waitFor(step.until, step.seconds || 60, from);
        return;
      } catch (error) {
        if (tries >= (step.retries || 0)) throw error;
      }
    }
  };
  try {
    await runSteps(steps, { report, browser, evaluate, waitFor, clickUntil, moveTo, push, read, now, seen });
  } finally {
    running = false;
    await pump;
  }
  if (readError) throw readError;
}

async function runSteps(steps, { report, browser, evaluate, waitFor, clickUntil, moveTo, push, read, now, seen }) {
  for (const step of steps) {
    if (step.wait_for !== undefined) await waitFor(step.wait_for, step.seconds || 60);
    if (step.wait !== undefined) await sleep(step.wait);
    if (step.move !== undefined) await moveTo(step.move);
    if (step.click !== undefined) await clickUntil(step, false);
    if (step.double_click !== undefined) await clickUntil(step, true);
    if (step.shot !== undefined) {
      const png = await evaluate("document.getElementById('screen').toDataURL('image/png')");
      writeFileSync(resolve(out, step.shot), Buffer.from(String(png).split(",")[1] || "", "base64"));
      report.shots.push({ name: step.shot, at: now() });
    }
    if (step.memory !== undefined) {
      const os = await memorySample(browser.pid, browser.profile);
      report.memory.push({ name: step.memory, at: now(), workers: null, os });
    }
    if (step.drag !== undefined) report.drags.push(await drag(step, { moveTo, push, evaluate, read, now, seen }));
  }
}

/** The drag: the button down at `step.drag`, `frames` relative moves along
 * `drag.mjs`'s path, `interval` ms apart, then up; the page's canvas draws
 * and the emulator's frames over it, and the serial lines meanwhile. */
async function drag(step, { moveTo, push, evaluate, read, now, seen }) {
  checkDrag(step);
  const from = step.drag;
  const points = dragPath(from, step.frames, step.amplitude, step.period);
  await moveTo(from);
  await sleep(300);
  const counts = () => evaluate("({ drawn: window.lazy.stats.frames, frame: window.lazy.stats.frame })");
  const before = await counts();
  const first = seen.length;
  await push(EV_BTN, 0, 1);
  const started = Date.now();
  const startedAt = now();
  const lateMs = [];
  let at = from;
  let failure = null;
  try {
    for (let i = 0; i < points.length; i++) {
      const due = started + (i + 1) * step.interval;
      const wait = due - Date.now();
      if (wait > 0) await sleep(wait);
      lateMs.push(Math.max(0, Date.now() - due));
      await push(EV_REL, points[i][0] - at[0], points[i][1] - at[1]);
      at = points[i];
    }
  } catch (error) {
    failure = error;
  }
  try {
    // The release a poll after the last move, so it cannot land first.
    await sleep(60);
    await push(EV_BTN, 0, 0);
  } catch (error) {
    if (failure === null) throw error;
  }
  if (failure !== null) throw failure;
  const sentMs = Date.now() - started;
  const after = await counts();
  await sleep(1500);
  await read();
  return {
    from,
    to: at,
    moves: points.length,
    startedAt,
    sentMs,
    lateMs,
    canvasDraws: after.drawn - before.drawn,
    guestFrames: after.frame - before.frame,
    lines: seen.slice(first),
  };
}

function launch(options) {
  return kind === "firefox" ? launchFirefox(options) : launchChrome(options);
}

async function main() {
  mkdirSync(out, { recursive: true });
  writeFileSync(logPath, "");
  const server = await serve(bundle);
  const { port } = server.address();
  const browser = await Promise.race([
    Promise.resolve().then(() =>
      launch({ binary: findBrowser(kind, value("--browser")), width: WIDTH, height: HEIGHT, scratch }),
    ),
    new Promise((_, reject) => setTimeout(() => reject(new Error("the browser did not answer in 120 s")), 120_000).unref()),
  ]).catch((error) => {
    appendFileSync(logPath, `TRY:BROWSER:FAIL:${String(error.message || error)}\n`);
    process.exit(1);
  });
  const report = { ok: false };
  let timedOut = false;
  const save = () => writeFileSync(reportPath, JSON.stringify(report, null, 1));
  const overall = setTimeout(() => {
    appendFileSync(logPath, `TRY:BROWSER:TIMEOUT:${seconds}\n`);
    report.error = `timeout after ${seconds} s`;
    timedOut = true;
    save();
    // The browser goes with this process either way (`cdp.mjs`, `bidi.mjs`).
    Promise.race([browser.close(), sleep(15_000)]).finally(() => process.exit(1));
  }, seconds * 1000);
  try {
    await drive(browser, `http://127.0.0.1:${port}/index.html`, report);
    report.ok = true;
  } catch (error) {
    // A timeout's own reason stays: the closing browser fails the step too.
    if (!timedOut) report.error = String((error && error.stack) || error);
    appendFileSync(logPath, `TRY:BROWSER:FAIL:${report.error.split("\n").join(" | ")}\n`);
  } finally {
    clearTimeout(overall);
    save();
    await browser.close().catch(() => {});
    server.close();
  }
}

await main();
