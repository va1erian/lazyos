// One run of the WebAssembly kernel on a fresh shared memory: the boot
// Worker first, then a Worker per task as the kernel asks for them
// (`start_thread`, stage WA2): an idle one when there is one (a retired
// task's Worker leaves its wait and waits for the next task), a new one
// otherwise. Workers are not ended mid-run: thousands of Worker starts
// and ends (a spawn and exit soak) now and then left a new Worker that never
// came up in Node, which stalled the run. The exception is a Worker that
// reports `dead`: a program's frames are under its wait, so it was not
// unwound, and it is ended. Every Worker's messages are put back in the
// order the kernel produced them (each carries a number from the run's one
// counter, taken while the Worker holds the CPU). The suite runner
// (`run.mjs`) and the boot runner (`boot.mjs`) both drive it.

import { Worker } from "node:worker_threads";

/** The kernel's memory, in 64 KiB pages: 1 GiB (`arch::wasm::layout`). */
export const PAGES = 16384;

/**
 * Run the kernel `module` until it ends: resolves with how it ended (an
 * `exit`, a `trap`, a `stall` with no output for `stallSeconds`, or `stop`
 * when `onLine` returned true), the tasks it started on Workers and the
 * most Workers alive at once. Every whole line the kernel writes goes to
 * `onLine`, in order.
 *
 * `firstCase` is what the `first_case` import returns (the suite's resume
 * point); `ramdisk`, a SharedArrayBuffer or null, the boot volume the
 * `ramdisk_*` imports hand over.
 */
export function runKernel({ module, epoch, firstCase = 0, ramdisk = null, stallSeconds, onLine }) {
  const memory = new WebAssembly.Memory({ initial: PAGES, maximum: PAGES, shared: true });
  const counter = new SharedArrayBuffer(4);
  const common = { module, memory, counter, epoch, firstCase, ramdisk };
  const all = new Set();
  // Task Workers that left their wait, free for the next task.
  const idle = [];
  const held = new Map();
  // The Worker that runs each slot's task.
  const bySlot = new Map();
  // Workers ended on purpose: one is replaced once.
  const ended = new WeakSet();
  let next = 0;
  let over = false;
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
      if (pending) onLine(pending);
      Promise.all([...all].map((worker) => worker.terminate())).then(() =>
        resolve({ outcome, threads, peak }),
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

    // End `worker` (it will never run kernel code again) and start a spare
    // ahead of the next task.
    function replace(worker) {
      if (ended.has(worker)) return;
      ended.add(worker);
      // A taken program's Worker stops in the host when it next makes for
      // the kernel (`enter.mjs`) and reports `dead`; it is never handed a
      // task meanwhile, idle or not.
      const at = idle.indexOf(worker);
      if (at >= 0) idle.splice(at, 1);
      worker.terminate();
      start({ role: "spare" });
    }

    function out(text) {
      lastOutput = Date.now();
      pending += text;
      const lines = pending.split("\n");
      pending = lines.pop();
      for (const line of lines) {
        if (onLine(line) && !over) done({ op: "stop" });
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
          let worker = idle.pop();
          if (worker) worker.postMessage(task);
          else worker = start({ role: "thread", ...task });
          bySlot.set(task.slot, worker);
          return;
        }
        case "end": {
          // The retired Worker leaves its wait and reports `left`, unless
          // the deadline timer took its CPU in its program's code: that one
          // never waits again, and is ended (WA2c).
          const worker = bySlot.get(message.slot);
          bySlot.delete(message.slot);
          if (message.kill && worker) replace(worker);
          return;
        }
        case "timer":
          start({ role: "timer", top: message.top, bell: message.bell });
          return;
        case "returned":
          // The boot never returns, nor does a task's entry.
          return done({ op: "trap", error: `a Worker returned (slot ${message.slot})` });
        default:
          return done(message);
      }
    }

    function accept(message, worker) {
      if (over) return;
      if (message.seq === undefined) {
        // Unordered news: a retired Worker, or a spare that came up. The
        // boot Worker is never retired.
        if (message.role === "boot") done({ op: "trap", error: "the boot Worker left" });
        else if (message.op === "left" || message.op === "ready") {
          if (!ended.has(worker)) idle.push(worker);
        }
        else {
          // `dead`: a program's frames lie under its wait, so it was not
          // unwound (`kernel.mjs`) and is never reused. A spare takes its
          // place ahead of the next task.
          replace(worker);
        }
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
