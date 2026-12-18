// Run the WebAssembly kernel's suite in Node (`tools/wasm/run.py` drives
// it): compile the module once, then run it from the first case on a fresh
// shared memory, the boot Worker first and a Worker per task as the kernel
// asks for them (`start_thread`, stage WA2): an idle one when there is one
// (a retired task's Worker leaves its wait and waits for the next task), a
// new one otherwise. Workers are never ended mid-run: thousands of Worker
// starts and ends (a spawn and exit soak) now and then left a new Worker
// that never came up in Node, which stalled the run. A case that stops the kernel
// (a trap, a panic, a stall with no output) cannot be recovered in place:
// its locks are held for ever. Every Worker of that run is ended and a
// fresh run on a fresh memory resumes at the next case, so one broken case
// costs one case, not the rest of the suite. Lines the kernel writes go to
// stdout as they are, in the order the kernel wrote them whichever Worker
// did; this runner's own lines start with `WASM:`.
//
//   node run.mjs <kernel.wasm> [--stall-seconds N] [--first-case N]

import { readFileSync } from "node:fs";
import { Worker } from "node:worker_threads";

const args = process.argv.slice(2);
const option = (name, fallback) => {
  const at = args.indexOf(name);
  return at >= 0 ? Number(args[at + 1]) : fallback;
};
const wasmPath = args[0];
const stallSeconds = option("--stall-seconds", 300);
let firstCase = option("--first-case", 0);

/** The kernel's memory, in 64 KiB pages: 1 GiB (`arch::wasm::layout`). */
const PAGES = 16384;
const module = await WebAssembly.compile(readFileSync(wasmPath));
const caseIndex = /^TEST:[^:]+:INFO:case=(\d+)\s*$/;
const epoch = process.hrtime.bigint();

/**
 * One run of the kernel from case `first`: resolves with how it ended, and
 * the last case it announced.
 */
function segment(first) {
  const memory = new WebAssembly.Memory({ initial: PAGES, maximum: PAGES, shared: true });
  const counter = new SharedArrayBuffer(4);
  const common = { module, memory, counter, epoch, firstCase: first };
  const all = new Set();
  // Task Workers that left their wait, free for the next task.
  const idle = [];
  const held = new Map();
  let next = 0;
  let over = false;
  let current = -1;
  let pending = "";
  let lastOutput = Date.now();
  let threads = 0;
  let peak = 0;

  return new Promise((resolve) => {
    const watchdog = setInterval(() => {
      if (Date.now() - lastOutput > stallSeconds * 1000) done({ op: "stall" });
    }, 1000);

    function done(outcome) {
      if (over) return;
      over = true;
      clearInterval(watchdog);
      if (pending) process.stdout.write(pending + "\n");
      Promise.all([...all].map((worker) => worker.terminate())).then(() =>
        resolve({ outcome, current, threads, peak }),
      );
    }

    function start(data) {
      const worker = new Worker(new URL("./kernel.mjs", import.meta.url), {
        workerData: { ...common, ...data },
      });
      all.add(worker);
      peak = Math.max(peak, all.size);
      worker.on("message", (message) => accept(message, worker));
      worker.on("error", (error) => done({ op: "trap", error: String(error) }));
      worker.on("exit", () => all.delete(worker));
      return worker;
    }

    function out(text) {
      lastOutput = Date.now();
      pending += text;
      const lines = pending.split("\n");
      pending = lines.pop();
      for (const line of lines) {
        const found = caseIndex.exec(line.trim());
        if (found) current = Number(found[1]);
        process.stdout.write(line + "\n");
      }
    }

    // A message in the kernel's order: what the Worker holding the CPU did.
    function handle(message) {
      switch (message.op) {
        case "out":
          return out(message.text);
        case "start": {
          threads += 1;
          const task = { slot: message.slot, frame: message.frame, generation: message.generation };
          const worker = idle.pop();
          if (worker) worker.postMessage(task);
          else start({ role: "thread", ...task });
          return;
        }
        case "end":
          // The retired Worker leaves its wait and reports `left`.
          return;
        case "returned":
          // The suite's boot never returns, nor does a task's entry.
          return done({ op: "trap", error: `a Worker returned (slot ${message.slot})` });
        default:
          return done(message);
      }
    }

    function accept(message, worker) {
      if (over) return;
      if (message.seq === undefined) {
        // `left`: a retired Worker, free for the next task. The boot Worker
        // is never retired.
        if (message.role === "boot") done({ op: "trap", error: "the boot Worker left" });
        else idle.push(worker);
        return;
      }
      held.set(message.seq, message);
      while (held.has(next) && !over) {
        const ready = held.get(next);
        held.delete(next);
        next += 1;
        handle(ready);
      }
    }

    start({ role: "boot" });
  });
}

let restarts = 0;
let threads = 0;
let peak = 0;
for (;;) {
  const { outcome, current, threads: started, peak: most } = await segment(firstCase);
  threads += started;
  peak = Math.max(peak, most);
  if (outcome.op === "exit" && outcome.code !== 2) {
    // The suite's own end (`tests::debug_exit`): 0 all passed, 1 not.
    // Tasks started on Workers, and the most Workers alive at once (each
    // is an isolate; idle ones are reused).
    console.log(`WASM:THREADS:${threads}:peak=${peak}`);
    console.log(`WASM:END:${outcome.code}:restarts=${restarts}`);
    process.exit(0);
  }
  const why = outcome.op === "exit" ? "halted (a panic)" : outcome.op === "stall"
    ? `no output for ${stallSeconds} s` : outcome.error || outcome.op;
  console.log(`WASM:STOPPED:case=${current}:${why.split("\n").join(" | ")}`);
  if (current < 0) {
    // Stopped before any case: the boot itself is broken.
    console.log("WASM:END:boot:restarts=" + restarts);
    process.exit(0);
  }
  firstCase = current + 1;
  restarts += 1;
}
