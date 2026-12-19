// A headless Firefox driven over WebDriver BiDi (Firefox has no DevTools
// protocol), with only what Node has built in (`WebSocket`, `net`,
// `child_process`): the Firefox half of stage WA3's browser harness
// (`browser.mjs`; `cdp.mjs` is Chrome's). The page it returns has the same
// methods as `cdp.mjs`'s, so the harness's steps run on either.
//
// The browser gets a profile of its own under `scratch` (never the user's:
// `-no-remote` and `-profile`), and only processes started on that profile
// are ever stopped: on Windows `firefox.exe` may hand the browser to
// another process, so a leftover is found by its profile path.

import { spawn, execFileSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:net";
import { join } from "node:path";
import { webDriverKeys } from "./keys.mjs";

/** Preferences that keep a fresh profile quiet: no first-run pages, no
 * updates, no telemetry. The engine's own settings are left as shipped,
 * so a run measures the browser people use. */
const PREFS = {
  "browser.shell.checkDefaultBrowser": false,
  "browser.startup.homepage_override.mstone": "ignore",
  "browser.aboutwelcome.enabled": false,
  "browser.startup.page": 0,
  "app.update.disabledForTesting": true,
  "app.update.auto": false,
  "datareporting.policy.dataSubmissionEnabled": false,
  "datareporting.healthreport.uploadEnabled": false,
  "toolkit.telemetry.reportingpolicy.firstRun": false,
  "toolkit.telemetry.enabled": false,
  "extensions.update.enabled": false,
};

/** A free TCP port on 127.0.0.1 for the remote agent to listen on. */
function freePort() {
  return new Promise((resolve, reject) => {
    const server = createServer();
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const { port } = server.address();
      server.close(() => resolve(port));
    });
  });
}

/** The BiDi session's socket, retried until the agent listens. */
async function connect(port, child) {
  const url = `ws://127.0.0.1:${port}/session`;
  const deadline = Date.now() + 60_000;
  for (;;) {
    // Any exit, a clean one or a signal too: no socket can come after it.
    if (child.exitCode !== null || child.signalCode !== null) {
      throw new Error(`the browser exited (${child.exitCode ?? child.signalCode})`);
    }
    try {
      return await new Promise((resolve, reject) => {
        const socket = new WebSocket(url);
        socket.addEventListener("open", () => resolve(socket), { once: true });
        socket.addEventListener("error", () => reject(new Error(`no BiDi socket at ${url}`)), { once: true });
      });
    } catch (error) {
      if (Date.now() > deadline) throw error;
      await new Promise((r) => setTimeout(r, 250));
    }
  }
}

/** One BiDi session: `send(method, params)` resolves with the result;
 * `on(method, handler)` gets events. */
class Session {
  constructor(socket) {
    this.socket = socket;
    this.next = 1;
    this.calls = new Map();
    this.handlers = new Map();
    socket.addEventListener("message", (event) => this.receive(JSON.parse(event.data)));
    socket.addEventListener("close", () => {
      for (const call of this.calls.values()) call.reject(new Error(`${call.method}: the browser went away`));
      this.calls.clear();
    });
  }

  receive(message) {
    if (message.type === "event") {
      for (const handler of this.handlers.get(message.method) || []) handler(message.params);
      return;
    }
    const call = this.calls.get(message.id);
    this.calls.delete(message.id);
    if (!call) return;
    if (message.type === "error") call.reject(new Error(`${call.method}: ${message.error}: ${message.message}`));
    else call.resolve(message.result);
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

/** The page: the same methods as `cdp.mjs`'s `CdpPage`. */
class BidiPage {
  constructor(session, context, version) {
    this.session = session;
    this.context = context;
    this.version = version;
  }

  /** `line(text)` for every console message, `error(text)` for every
   * uncaught exception of the page's own realm. */
  watch(line, error) {
    this.session.on("log.entryAdded", (entry) => {
      if (entry.source && entry.source.context && entry.source.context !== this.context) return;
      if (entry.type === "console") line(entry.text ?? "");
      else if (entry.type === "javascript") error(`${entry.text ?? ""} ${entry.stackTrace ? JSON.stringify(entry.stackTrace) : ""}`);
    });
    return this.session.send("session.subscribe", { events: ["log.entryAdded"] });
  }

  /** Run `source` in the page before its own scripts, on every load. */
  preload(source) {
    return this.session.send("script.addPreloadScript", {
      functionDeclaration: `() => {\n${source}\n}`,
      contexts: [this.context],
    });
  }

  async open(url, width, height) {
    await this.session.send("browsingContext.setViewport", {
      context: this.context,
      viewport: { width, height },
      devicePixelRatio: 1,
    });
    await this.session.send("browsingContext.navigate", { context: this.context, url, wait: "none" });
  }

  /** The value of `expression` (awaited), through JSON. */
  async evaluate(expression) {
    const result = await this.session.send("script.evaluate", {
      expression: `(async () => JSON.stringify(await (${expression})))()`,
      target: { context: this.context },
      awaitPromise: true,
      resultOwnership: "none",
    });
    if (result.type === "exception") throw new Error(`${expression}: ${result.exceptionDetails.text}`);
    return result.result.type === "string" ? JSON.parse(result.result.value) : undefined;
  }

  pointer(actions) {
    return this.session.send("input.performActions", {
      context: this.context,
      actions: [{ type: "pointer", id: "mouse", parameters: { pointerType: "mouse" }, actions }],
    });
  }

  move([x, y]) {
    return this.pointer([{ type: "pointerMove", x, y, duration: 0 }]);
  }

  click([x, y]) {
    return this.pointer([
      { type: "pointerMove", x, y, duration: 0 },
      { type: "pointerDown", button: 0 },
      { type: "pointerUp", button: 0 },
    ]);
  }

  /** The left button down at `at`, a move with it held, and up (a drag,
   * WA5): the pointer's state lasts from one action list to the next. */
  down([x, y]) {
    return this.pointer([
      { type: "pointerMove", x, y, duration: 0 },
      { type: "pointerDown", button: 0 },
    ]);
  }

  drag(at) {
    return this.move(at);
  }

  up([x, y]) {
    return this.pointer([
      { type: "pointerMove", x, y, duration: 0 },
      { type: "pointerUp", button: 0 },
    ]);
  }

  key(name) {
    return this.session.send("input.performActions", {
      context: this.context,
      actions: [{ type: "key", id: "keyboard", actions: webDriverKeys(name) }],
    });
  }

  async screenshot(width, height) {
    const shot = await this.session.send("browsingContext.captureScreenshot", {
      context: this.context,
      origin: "viewport",
      format: { type: "image/png" },
      clip: { type: "box", x: 0, y: 0, width, height },
    });
    return Buffer.from(shot.data, "base64");
  }
}

/** The pids of every process whose command line names `profile`. */
function onProfile(profile) {
  try {
    if (process.platform === "win32") {
      const script = `Get-CimInstance Win32_Process | Where-Object { $_.CommandLine -and $_.CommandLine.Contains($env:LAZYOS_PROFILE) } | ForEach-Object { $_.ProcessId }`;
      const out = execFileSync("powershell", ["-NoProfile", "-Command", script], {
        env: { ...process.env, LAZYOS_PROFILE: profile },
        encoding: "utf8",
      });
      return out.split(/\s+/).filter(Boolean).map(Number).filter((pid) => pid !== process.pid);
    }
    const out = execFileSync("ps", ["-eo", "pid=,args="], { encoding: "utf8" });
    return out
      .split("\n")
      .filter((line) => line.includes(profile))
      .map((line) => Number(line.trim().split(/\s+/)[0]))
      .filter((pid) => pid && pid !== process.pid);
  } catch {
    return [];
  }
}

/**
 * Start Firefox `binary` headless on a fresh profile under `scratch`;
 * resolves with `{ page, close, kill }` as `cdp.mjs`'s `launch`. `sandbox`
 * false turns the content sandbox off (`MOZ_DISABLE_CONTENT_SANDBOX`).
 */
export async function launch({ binary, scratch, sandbox = true }) {
  const profile = mkdtempSync(join(scratch, "firefox-"));
  writeFileSync(
    join(profile, "user.js"),
    Object.entries(PREFS).map(([key, value]) => `user_pref(${JSON.stringify(key)}, ${JSON.stringify(value)});\n`).join(""),
  );
  const port = await freePort();
  const env = { ...process.env };
  if (!sandbox) env.MOZ_DISABLE_CONTENT_SANDBOX = "1";
  const args = ["-headless", "-no-remote", "-wait-for-browser", "-profile", profile, "--remote-debugging-port", String(port), "about:blank"];
  const child = spawn(binary, args, { stdio: ["ignore", "ignore", "ignore"], env });
  const kill = () => {
    if (child.exitCode === null) child.kill();
    for (const pid of onProfile(profile)) {
      try {
        process.kill(pid);
      } catch {
        // Gone already.
      }
    }
  };
  process.once("exit", kill);
  for (const signal of ["SIGINT", "SIGTERM"]) {
    process.once(signal, () => {
      kill();
      process.exit(1);
    });
  }
  const removeProfile = async () => {
    for (let tries = 0; tries < 20; tries++) {
      try {
        rmSync(profile, { recursive: true, force: true });
        return;
      } catch {
        await new Promise((r) => setTimeout(r, 500));
      }
    }
  };
  let session;
  let page;
  try {
    const started = new Promise((_, reject) => child.once("error", (error) => reject(new Error(`the browser did not start: ${error.message}`))));
    session = new Session(await Promise.race([connect(port, child), started]));
    const { capabilities } = await session.send("session.new", { capabilities: {} });
    const { contexts } = await session.send("browsingContext.getTree", {});
    if (!contexts.length) throw new Error("the browser has no page");
    page = new BidiPage(session, contexts[0].context, `${capabilities.browserName} ${capabilities.browserVersion}`);
  } catch (error) {
    kill();
    await removeProfile();
    throw error;
  }
  let closed = false;
  const close = async () => {
    if (closed) return;
    closed = true;
    const gone = child.exitCode !== null ? Promise.resolve() : new Promise((resolve) => child.once("exit", resolve));
    try {
      await Promise.race([session.send("browser.close"), new Promise((r) => setTimeout(r, 5000))]);
    } catch {
      // Closing is best effort; the kill below ends it either way.
    }
    await Promise.race([gone, new Promise((r) => setTimeout(r, 10_000))]);
    // Whatever is still on the profile (a browser `-wait-for-browser`
    // did not wait for, a content process) is ours to end.
    for (let tries = 0; tries < 10 && onProfile(profile).length; tries++) await new Promise((r) => setTimeout(r, 500));
    kill();
    await removeProfile();
  };
  return { page, close, kill, pid: child.pid, profile };
}
