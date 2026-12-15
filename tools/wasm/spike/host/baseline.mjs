// How much of a task's memory is the Worker itself: start N empty Workers
// on Node or Bun and print the resident memory each one added.
import { Worker } from "node:worker_threads";

const n = Number(process.argv[2] || 128);
const rss = () => process.memoryUsage().rss / 1048576;
const before = rss();
const t0 = performance.now();
const workers = Array.from({ length: n }, () => new Worker(new URL("./empty_worker.mjs", import.meta.url)));
await Promise.all(workers.map((w) => new Promise((r) => w.once("message", r))));
const ms = performance.now() - t0;
await new Promise((r) => setTimeout(r, 200));
console.log(JSON.stringify({ workers: n, spawn_ms_each: +(ms / n).toFixed(2), rss_mb_each: +((rss() - before) / n).toFixed(2) }));
process.exit(0);
