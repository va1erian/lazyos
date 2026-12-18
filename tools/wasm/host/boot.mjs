// Boot the WebAssembly kernel in Node (stage WA2b, `tools/wasm/boot.py`
// drives it): one run, the boot volume handed over as the ramdisk, every
// line the kernel writes to stdout in the order it wrote them. The run ends
// when every `--expect` text has been seen on some line, when the kernel
// stops (an exit, a trap, a stall), or after `--seconds`; this runner's own
// last line says which:
//
//   WASM:BOOT:END:<seen|timeout|exit=N|trap|stall>:threads=N:peak=N
//
//   node boot.mjs <kernel.wasm> --ramdisk <image> [--seconds N]
//       [--stall-seconds N] [--expect TEXT]...

import { readFileSync } from "node:fs";
import { runKernel } from "./workers.mjs";

const args = process.argv.slice(2);
const value = (name, fallback) => {
  const at = args.indexOf(name);
  return at >= 0 ? args[at + 1] : fallback;
};
const expected = args.flatMap((arg, at) => (arg === "--expect" ? [args[at + 1]] : []));
const seconds = Number(value("--seconds", 120));
const stallSeconds = Number(value("--stall-seconds", 60));

const module = await WebAssembly.compile(readFileSync(args[0]));
// The boot volume, on memory every Worker can read (the boot Worker copies
// it into the kernel's memory).
const image = readFileSync(value("--ramdisk"));
const ramdisk = new SharedArrayBuffer(image.length);
new Uint8Array(ramdisk).set(image);

const missing = new Set(expected);
let timedOut = false;
const onLine = (line) => {
  process.stdout.write(line + "\n");
  for (const text of missing) {
    if (line.includes(text)) missing.delete(text);
  }
  return timedOut || (expected.length > 0 && missing.size === 0);
};
// A run past its time stops at the next line, or at the stall watchdog.
const timer = setTimeout(() => {
  timedOut = true;
}, seconds * 1000);

const epoch = process.hrtime.bigint();
const { outcome, threads, peak } = await runKernel({ module, epoch, ramdisk, stallSeconds, onLine });
clearTimeout(timer);
const why = {
  stop: timedOut && missing.size > 0 ? "timeout" : "seen",
  exit: `exit=${outcome.code}`,
  stall: timedOut ? "timeout" : "stall",
}[outcome.op] ?? "trap";
if (why === "trap") console.log(`WASM:BOOT:TRAP:${String(outcome.error).split("\n").join(" | ")}`);
console.log(`WASM:BOOT:END:${why}:threads=${threads}:peak=${peak}`);
process.exit(0);
