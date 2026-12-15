// The machine: one shared kernel memory, its layout, and how a task is
// started. Runs unchanged on Node, Bun and in a page.

import { helperBytes } from "./helper.mjs";

let NodeWorker = null;
let readFile = null;
try {
  ({ Worker: NodeWorker } = await import("node:worker_threads"));
  ({ readFile } = await import("node:fs/promises"));
} catch {}

const PAGE = 65536;
const STACK = PAGE; // per task; the spike's kernel paths are shallow
export const REGION = 16 * 1024 * 1024; // scratch, surface and framebuffer each
export const MAX_TASKS = 1024;

const up = (n, a) => Math.ceil(n / a) * a;

async function load(name) {
  const url = new URL(`../target/wasm32-unknown-unknown/release/${name}.wasm`, import.meta.url);
  const bytes = readFile ? await readFile(url) : new Uint8Array(await (await fetch(url)).arrayBuffer());
  return WebAssembly.compile(bytes);
}

export const now = () => performance.timeOrigin + performance.now();

export async function boot() {
  const kmem = new WebAssembly.Memory({ initial: 2048, maximum: 4096, shared: true });
  const [kernel, prog] = await Promise.all([load("spike_kernel"), load("spike_prog")]);
  // An engine without multi-memory refuses the helper; the Workers then copy
  // through JavaScript instead.
  const helper = await WebAssembly.compile(helperBytes()).catch(() => null);
  // The boot instance runs on the linker's own stack; nothing else uses it.
  const refuse = () => { throw new Error("the boot instance has no program"); };
  const host = { copy_in: refuse, copy_out: refuse, copy_in_js: refuse, copy_out_js: refuse, user_len: () => 0, terminate: refuse, exit_now: refuse };
  const k0 = new WebAssembly.Instance(kernel, { env: { memory: kmem }, host }).exports;
  const tlsSize = up(Math.max(k0.__tls_size.value, 16), 16);
  const regions = up(k0.__heap_base.value, PAGE);
  const layout = { scratch: regions, surface: regions + REGION, framebuffer: regions + 2 * REGION };
  layout.tls = regions + 3 * REGION;
  layout.stacks = up(layout.tls + MAX_TASKS * tlsSize, PAGE);
  layout.end = layout.stacks + MAX_TASKS * STACK;
  if (layout.end > kmem.buffer.byteLength) throw new Error(`layout needs ${layout.end} bytes`);
  k0.k_boot(layout.scratch, layout.surface, layout.framebuffer, REGION);
  const u32 = new Uint32Array(kmem.buffer);
  const word = (what, i = 0) => Atomics.load(u32, k0.k_addr(what) / 4 + i);
  return {
    kmem, kernel, prog, helper, k0, layout, tlsSize, epoch: now(), next: 1, tasks: new Map(),
    syscalls: () => word(0), state: (t) => word(1, t), reaped: () => word(2), entries: (t) => word(3, t),
  };
}

function thread() {
  const url = new URL("./worker.mjs", import.meta.url);
  if (NodeWorker) {
    const w = new NodeWorker(url);
    return { post: (m) => w.postMessage(m), on: (f) => w.on("message", f), terminate: () => w.terminate(), onError: (f) => w.on("error", f) };
  }
  const w = new Worker(url, { type: "module" });
  return {
    post: (m) => w.postMessage(m), on: (f) => { w.onmessage = (e) => f(e.data); }, terminate: async () => w.terminate(),
    onError: (f) => { w.onerror = (e) => { e.preventDefault?.(); f(new Error(e.message)); }; },
  };
}

// Start a task running `run = [mode, batches, per, a, b]`. The result has a
// promise per event; `gone` settles once the Worker has been terminated.
export function spawn(m, run) {
  const task = m.next++;
  if (task >= MAX_TASKS) throw new Error("out of task slots");
  const w = thread();
  const t = { task, at: {} };
  const event = (name) => new Promise((resolve) => { t.at[name] = resolve; });
  // A Worker that could not even start (no memory left for it) fails here.
  const failed = new Promise((_, reject) => w.onError(reject));
  failed.catch(() => {});
  t.ready = Promise.race([event("ready"), failed]);
  t.done = event("done");
  t.exited = event("exited");
  t.terminated = event("terminated");
  m.tasks.set(task, t);
  // Resolves with the time the Worker was gone, or null if the engine had
  // not ended it after two seconds (seen on Bun for a Worker that spins).
  t.terminate = () => Promise.race([
    Promise.resolve(w.terminate()).then(() => now() - m.epoch),
    sleep(2000).then(() => null),
  ]);
  t.gone = Promise.race([Promise.race([t.done, t.exited]).then(() => t.terminate()), t.terminated]);
  w.on((msg) => {
    if (msg.op === "hello") {
      w.post({
        task, run, kmem: m.kmem, kernel: m.kernel, prog: m.prog, helper: m.helper, epoch: m.epoch,
        tls: m.layout.tls + task * m.tlsSize, stackTop: m.layout.stacks + (task + 1) * STACK - 16,
      });
    } else if (msg.op === "trap") {
      t.at.done({ value: NaN, samples: [], error: msg.error });
    } else if (msg.op === "terminate") {
      // A kill caught its target in its program: only this thread can end
      // that Worker. `msg.at` is the killer's clock inside the kill syscall.
      const target = m.tasks.get(msg.task);
      const receivedAt = now() - m.epoch;
      target.terminate().then((goneAt) => target.at.terminated({ askedAt: msg.at, receivedAt, goneAt }));
    } else {
      t.at[msg.op]?.(msg);
    }
  });
  return t;
}

// Median, 99th percentile and minimum of the batches after warm-up.
export function stats(samples) {
  const s = samples.slice(Math.floor(samples.length / 10)).sort((x, y) => x - y);
  if (!s.length) return null;
  const at = (q) => s[Math.min(s.length - 1, Math.floor(q * s.length))];
  const r = (x) => Math.round(x * 10) / 10;
  return { median: r(at(0.5)), p99: r(at(0.99)), min: r(s[0]), batches: s.length };
}

export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
