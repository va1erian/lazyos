# WA0a: the WebAssembly feasibility spike

A two-module prototype of the execution model in
[`docs/arch-abstraction-plan.md`](../../../docs/arch-abstraction-plan.md)
(section 5.2). It is not part of the OS build; it exists to answer the plan's
questions with measurements, which are recorded in section 5.6 of the plan
and, raw, in `results/`.

| Piece | What it is |
|---|---|
| `kernel/` | The kernel module: entry lock, task states and kill, a blocking channel, copy and present syscalls. One instance per Worker, all on one shared memory. |
| `prog/` | The program module: one `run` mode per measurement or kill victim. Reaches the kernel only through its `lazyos.syscall` import. |
| `host/helper.mjs` | The two-memory copy module, assembled by hand. |
| `host/worker.mjs` | One task: wires a kernel instance and a program instance together in a Worker. |
| `host/rig.mjs`, `host/bench.mjs` | The kernel memory's layout, task spawn, and the cases. |
| `host/cli.mjs`, `index.html`, `serve.py` | Run it on Node or Bun, or in a page. |

## Running it

Needs the repo's pinned nightly with `rust-src` (already in
`rust-toolchain.toml`); nothing else is installed.

```bash
cd tools/wasm/spike
cargo build --release          # both modules, wasm32 with shared memory
node host/cli.mjs              # V8
bun host/cli.mjs               # JavaScriptCore
python serve.py                # then open http://localhost:8377/ in a browser
```

A run takes one to two minutes and prints one JSON report. Timings are the
median and 99th percentile of batches after a warm-up tenth; run it on an
idle machine, and in a page keep the tab visible.
