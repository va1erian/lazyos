// What differs between Node and a page for the kernel's Workers (stage WA3,
// docs/arch-abstraction-plan.md 5.2: the machine is the page). Everything
// else in `host/` is plain JavaScript both run: `workers.mjs` starts Workers
// through `spawn`, and a Worker (`kernel.mjs`) reads its start data and
// talks to its runner through `parent`. In Node these are `worker_threads`;
// in a page, a module Worker (`worker_page.mjs`) whose first message names
// the module to run and its start data. Nothing here awaits at the top
// level: a Worker whose module graph awaits and then blocks in
// `Atomics.wait` stopped V8 in Node ("location_ != nullptr").
//
// The clock is here too: Node's `process.hrtime` is one monotonic clock for
// every thread, while a page's Workers each have their own `performance`
// origin, so their readings are put on one line and never let go back
// (`clockNs`).

const NODE = typeof process !== "undefined" && Boolean(process.versions && process.versions.node);

const threads = NODE ? process.getBuiltinModule("node:worker_threads") : null;

/** Whether this is Node (else a page or one of its Workers). */
export const inNode = NODE;

/**
 * Start a Worker running `url` with start data `data`; `on` gets its
 * messages, errors and exit. Returns `{ post, terminate }`.
 */
export function spawn(url, data, on) {
  if (NODE) {
    const worker = new threads.Worker(url, { workerData: data });
    worker.on("message", on.message);
    worker.on("error", (error) => on.error(String(error)));
    worker.on("exit", on.exit);
    return { post: (message) => worker.postMessage(message), terminate: () => worker.terminate() };
  }
  const worker = new Worker(new URL("./worker_page.mjs", import.meta.url), { type: "module" });
  worker.onmessage = (event) => on.message(event.data);
  worker.onerror = (event) => {
    event.preventDefault();
    on.error(String(event.message || event));
  };
  worker.postMessage({ entry: String(url), data });
  return {
    post: (message) => worker.postMessage(message),
    // A page has no exit event: a terminated Worker is gone at once.
    terminate: () => {
      worker.terminate();
      on.exit();
      return Promise.resolve();
    },
  };
}

/** This Worker's start data (in a page, from its first message, which
 * `worker_page.mjs` keeps before it imports the Worker's module). */
export const workerData = NODE ? threads.workerData : globalThis.lazyosWorkerData;

/** This Worker's runner: `postMessage` and `on("message", f)`. */
export const parent = NODE
  ? threads.parentPort
  : {
      postMessage: (message) => self.postMessage(message),
      on: (_kind, handler) => self.addEventListener("message", (event) => handler(event.data)),
    };

/** A clock reading in nanoseconds on a line every Worker shares. */
function rawNs() {
  if (NODE) return process.hrtime.bigint();
  // In two parts: the origin in microseconds and the offset in nanoseconds
  // each fit a double exactly; their sum in nanoseconds would not.
  const origin = BigInt(Math.round(performance.timeOrigin * 1e3)) * 1000n;
  return origin + BigInt(Math.round(performance.now() * 1e6));
}

/** The run's epoch: what `clockNs` counts from. */
export const epochNs = rawNs;

/**
 * Nanoseconds since `epoch`, never less than any reading taken before on
 * any Worker sharing `last` (a BigInt64Array of one word on shared
 * memory). In Node the clock is monotonic already.
 */
export function clockNs(epoch, last) {
  const now = rawNs() - epoch;
  if (NODE || !last) return now;
  for (;;) {
    const seen = Atomics.load(last, 0);
    if (now <= seen) return seen;
    if (Atomics.compareExchange(last, 0, seen, now) === seen) return now;
  }
}

/** An error as one text: its name and message, then its stack. V8's stack
 * starts with both; SpiderMonkey's (Firefox) is only the frames, which
 * would hide what was thrown. */
export function errorText(error) {
  const head = String(error);
  const stack = error && typeof error.stack === "string" ? error.stack : "";
  if (!stack) return head;
  return stack.startsWith(head) ? stack : `${head}\n${stack}`;
}
