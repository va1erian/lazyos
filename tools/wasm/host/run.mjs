// Run the WebAssembly kernel's suite in Node (`tools/wasm/run.py` drives
// it): compile the module once, then run it from the first case on a fresh
// shared memory, the boot Worker first and a Worker per task as the kernel
// asks for them (`start_thread`, stage WA2). A case that stops the kernel
// (a trap, a panic, a stall with no output) cannot be recovered in place:
// its locks are held for ever. Every Worker of that run is ended and a
// fresh run on a fresh memory resumes at the next case, so one broken case
// costs one case, not the rest of the suite. Lines the kernel writes go to
// stdout as they are, in the order the kernel wrote them whichever Worker
// did; this runner's own lines start with `WASM:`.
//
//   node run.mjs <kernel.wasm> [--stall-seconds N] [--first-case N]

import { readFileSync } from "node:fs";
import { runKernel } from "./workers.mjs";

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
const epoch = process.hrtime.bigint();

/**
 * One run of the kernel from case `first`: resolves with how it ended, and
 * the last case it announced.
 */
async function segment(first) {
  let current = -1;
  const onLine = (line) => {
    const found = caseIndex.exec(line.trim());
    if (found) current = Number(found[1]);
    process.stdout.write(line + "\n");
    return false;
  };
  const ran = await runKernel({ module, epoch, firstCase: first, stallSeconds, onLine });
  return { ...ran, current };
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
