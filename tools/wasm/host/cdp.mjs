// A headless Chrome (or Edge) driven over the DevTools protocol, with only
// what Node has built in (`WebSocket`, `fetch`, `child_process`): stage WA3's
// browser harness (`browser.mjs`; `bidi.mjs` is Firefox's, with a page of
// the same methods). One browser, one page, closed at the end.

import { spawn } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { join } from "node:path";
import { keyFor } from "./keys.mjs";

/** One DevTools session over a WebSocket: `send(method, params)` resolves
 * with the result; `on(method, handler)` gets events. */
class Session {
  constructor(socket) {
    this.socket = socket;
    this.next = 1;
    this.calls = new Map();
    this.handlers = new Map();
    socket.addEventListener("message", (event) => this.receive(JSON.parse(event.data)));
    // A call the browser can no longer answer fails rather than hangs.
    socket.addEventListener("close", () => {
      for (const call of this.calls.values()) call.reject(new Error(`${call.method}: the browser went away`));
      this.calls.clear();
    });
  }

  receive(message) {
    if (message.id !== undefined) {
      const call = this.calls.get(message.id);
      this.calls.delete(message.id);
      if (!call) return;
      if (message.error) call.reject(new Error(`${call.method}: ${message.error.message}`));
      else call.resolve(message.result);
      return;
    }
    for (const handler of this.handlers.get(message.method) || []) handler(message.params);
  }

  send(method, params = {}) {
    const id = this.next++;
    return new Promise((resolve, reject) => {
      if (this.socket.readyState !== WebSocket.OPEN) {
        reject(new Error(`${method}: the browser went away`));
        return;
      }
      this.calls.set(id, { resolve, reject, method });
      this.socket.send(JSON.stringify({ id, method, params }));
    });
  }

  on(method, handler) {
    if (!this.handlers.has(method)) this.handlers.set(method, []);
    this.handlers.get(method).push(handler);
  }
}

/** The page the harness drives (`browser.mjs`): console lines, loading,
 * evaluation, the browser's own input events and screenshots. */
class CdpPage {
  constructor(session, version) {
    this.session = session;
    this.version = version;
  }

  /** `line(text)` for every console call, `error(text)` for every
   * uncaught exception; on before the page loads, so nothing is missed. */
  async watch(line, error) {
    this.session.on("Runtime.consoleAPICalled", (event) =>
      line(event.args.map((arg) => (arg.value !== undefined ? String(arg.value) : arg.description || "")).join(" ")),
    );
    this.session.on("Runtime.exceptionThrown", (event) =>
      error(`${event.exceptionDetails.text} ${event.exceptionDetails.exception?.description || ""}`),
    );
    await this.session.send("Runtime.enable");
    await this.session.send("Page.enable");
  }

  /** Run `source` in the page before its own scripts, on every load. */
  preload(source) {
    return this.session.send("Page.addScriptToEvaluateOnNewDocument", { source });
  }

  async open(url, width, height) {
    await this.session.send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
    await this.session.send("Page.navigate", { url });
  }

  /** The value of `expression` (awaited). */
  async evaluate(expression) {
    const result = await this.session.send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
    if (result.exceptionDetails) throw new Error(`${expression}: ${result.exceptionDetails.text}`);
    return result.result.value;
  }

  mouse(type, [x, y], extra = {}) {
    return this.session.send("Input.dispatchMouseEvent", { type, x, y, button: "none", buttons: 0, ...extra });
  }

  move(at) {
    return this.mouse("mouseMoved", at);
  }

  async click(at) {
    await this.mouse("mouseMoved", at);
    await this.mouse("mousePressed", at, { button: "left", buttons: 1, clickCount: 1 });
    await this.mouse("mouseReleased", at, { button: "left", buttons: 0, clickCount: 1 });
  }

  /** The left button down at `at`, a move with it held, and up (a drag,
   * WA5). */
  down(at) {
    return this.mouse("mousePressed", at, { button: "left", buttons: 1, clickCount: 1 });
  }

  drag(at) {
    return this.mouse("mouseMoved", at, { button: "left", buttons: 1 });
  }

  up(at) {
    return this.mouse("mouseReleased", at, { button: "left", buttons: 0, clickCount: 1 });
  }

  async key(name) {
    const { code, key, text, shift } = keyFor(name);
    const modifiers = shift ? 8 : 0;
    const send = (params) => this.session.send("Input.dispatchKeyEvent", params);
    if (shift) await send({ type: "rawKeyDown", code: "ShiftLeft", key: "Shift", modifiers });
    await send({ type: text ? "keyDown" : "rawKeyDown", code, key, text, modifiers });
    await send({ type: "keyUp", code, key, modifiers });
    if (shift) await send({ type: "keyUp", code: "ShiftLeft", key: "Shift" });
  }

  async screenshot(width, height) {
    const shot = await this.session.send("Page.captureScreenshot", {
      format: "png",
      clip: { x: 0, y: 0, width, height, scale: 1 },
    });
    return Buffer.from(shot.data, "base64");
  }
}

/** Open a WebSocket to `url`. */
function connect(url) {
  return new Promise((resolve, reject) => {
    const socket = new WebSocket(url);
    socket.addEventListener("open", () => resolve(socket), { once: true });
    socket.addEventListener("error", () => reject(new Error(`no DevTools socket at ${url}`)), { once: true });
  });
}

/** The DevTools endpoint the browser prints on stderr once it listens. */
function endpoint(child) {
  return new Promise((resolve, reject) => {
    let text = "";
    const timer = setTimeout(() => reject(new Error(`the browser never listened:\n${text}`)), 30_000);
    const listen = (chunk) => {
      text += chunk;
      const found = /DevTools listening on (ws:\/\/\S+)/.exec(text);
      if (found) {
        clearTimeout(timer);
        // Nothing more is read from it, but it is drained so the browser
        // never blocks on a full pipe.
        child.stderr.off("data", listen);
        child.stderr.resume();
        resolve(found[1]);
      }
    };
    child.stderr.on("data", listen);
    child.on("exit", (code) => reject(new Error(`the browser exited (${code}):\n${text}`)));
    child.once("error", (error) => reject(new Error(`the browser did not start: ${error.message}`)));
  });
}

/**
 * Start `binary` headless with a `width` x `height` window at scale 1 and
 * a profile of its own under `scratch`; resolves with `{ page, close,
 * kill }`, `page` a session on its first tab, `kill` the browser at once
 * (also done when this process exits, and when the launch fails). `sandbox` false adds `--no-sandbox`
 * (a CI runner whose kernel refuses Chrome's sandbox).
 */
export async function launch({ binary, width, height, scratch, sandbox = true }) {
  const profile = mkdtempSync(join(scratch, "chrome-"));
  const args = [
    "--headless=new",
    "--remote-debugging-port=0",
    `--user-data-dir=${profile}`,
    `--window-size=${width},${height}`,
    "--force-device-scale-factor=1",
    "--no-first-run",
    "--no-default-browser-check",
    "--disable-extensions",
    "--disable-background-networking",
    "--disable-component-update",
    "--disable-sync",
    "--mute-audio",
    "about:blank",
  ];
  if (!sandbox) args.unshift("--no-sandbox");
  const child = spawn(binary, args, { stdio: ["ignore", "ignore", "pipe"] });
  // However this process ends, the browser ends with it.
  const kill = () => {
    if (child.exitCode === null) child.kill();
  };
  process.once("exit", kill);
  for (const signal of ["SIGINT", "SIGTERM"]) {
    process.once(signal, () => {
      kill();
      process.exit(1);
    });
  }
  let page;
  let browser;
  try {
    const browserUrl = await endpoint(child);
    const base = new URL(browserUrl);
    const targets = await (await fetch(`http://${base.host}/json/list`)).json();
    const tab = targets.find((target) => target.type === "page");
    if (!tab) throw new Error("the browser has no page");
    browser = new Session(await connect(browserUrl));
    const { product } = await browser.send("Browser.getVersion");
    page = new CdpPage(new Session(await connect(tab.webSocketDebuggerUrl)), product);
  } catch (error) {
    kill();
    rmSync(profile, { recursive: true, force: true, maxRetries: 10, retryDelay: 500 });
    throw error;
  }
  let closed = false;
  const close = async () => {
    if (closed) return;
    closed = true;
    const exited = child.exitCode !== null || child.signalCode !== null;
    const gone = exited ? Promise.resolve() : new Promise((resolve) => child.once("exit", resolve));
    try {
      await Promise.race([browser.send("Browser.close"), new Promise((r) => setTimeout(r, 5000))]);
    } catch {
      // Closing is best effort; the kill below ends it either way.
    }
    await Promise.race([gone, new Promise((r) => setTimeout(r, 5000))]);
    kill();
    // Chrome's helpers may hold the profile a moment after it exits.
    for (let tries = 0; tries < 10; tries++) {
      try {
        rmSync(profile, { recursive: true, force: true });
        break;
      } catch {
        await new Promise((r) => setTimeout(r, 500));
      }
    }
  };
  // The browser's first process and its profile: where its process tree
  // is found (`memory.mjs`).
  return { page, close, kill, pid: child.pid, profile };
}
