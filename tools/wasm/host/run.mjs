// Run the WebAssembly kernel's suite in Node (`tools/wasm/run.py` drives
// it): compile the module once, then run it on a Worker (one CPU) from the
// first case. A case that stops the kernel (a trap, a panic, a stall with
// no output) cannot be recovered in place: its locks are held for ever. The
// Worker is ended and a fresh one resumes at the next case, so one broken
// case costs one case, not the rest of the suite. Lines the kernel writes go
// to stdout as they are; this runner's own lines start with `WASM:`.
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

const module = await WebAssembly.compile(readFileSync(wasmPath));
const caseIndex = /^TEST:[^:]+:INFO:case=(\d+)\s*$/;

/** A fresh Worker running the kernel from case `first`. */
function segment(first) {
  return new Worker(new URL("./kernel.mjs", import.meta.url), {
    workerData: { module, firstCase: first },
  });
}

let restarts = 0;
for (;;) {
  const worker = segment(firstCase);
  let current = -1;
  let pending = "";
  let lastOutput = Date.now();
  const outcome = await new Promise((resolve) => {
    const watchdog = setInterval(() => {
      if (Date.now() - lastOutput > stallSeconds * 1000) resolve({ op: "stall" });
    }, 1000);
    const done = (value) => {
      clearInterval(watchdog);
      resolve(value);
    };
    worker.on("message", (message) => {
      if (message.op !== "out") return done(message);
      lastOutput = Date.now();
      pending += message.text;
      const lines = pending.split("\n");
      pending = lines.pop();
      for (const line of lines) {
        const found = caseIndex.exec(line.trim());
        if (found) current = Number(found[1]);
        process.stdout.write(line + "\n");
      }
    });
    worker.on("error", (error) => done({ op: "trap", error: String(error) }));
    worker.on("exit", () => done({ op: "returned" }));
  });
  if (pending) process.stdout.write(pending + "\n");
  await worker.terminate();
  if (outcome.op === "exit" && outcome.code !== 2) {
    // The suite's own end (`tests::debug_exit`): 0 all passed, 1 not.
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
