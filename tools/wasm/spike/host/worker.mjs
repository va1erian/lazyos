// One task: this Worker holds a kernel instance on the shared kernel memory
// and a program instance on the task's own memory, and wires the program's
// syscall import straight to the kernel instance's export.

let port;
try {
  const { parentPort } = await import("node:worker_threads");
  port = { post: (m) => parentPort.postMessage(m), on: (f) => parentPort.on("message", f) };
} catch {
  port = { post: (m) => postMessage(m), on: (f) => { onmessage = (e) => f(e.data); } };
}

class Exit extends Error {}

function start(m) {
  const clock = () => performance.timeOrigin + performance.now() - m.epoch;
  const umem = new WebAssembly.Memory({ initial: 512, maximum: 1024, shared: true });
  const k8 = new Uint8Array(m.kmem.buffer);
  const u8 = new Uint8Array(umem.buffer);
  const copyIn = (dst, src, len) => k8.set(u8.subarray(src, src + len), dst);
  const copyOut = (dst, src, len) => u8.set(k8.subarray(src, src + len), dst);
  // The helper module where the engine has multi-memory, JavaScript otherwise.
  const helper = m.helper
    ? new WebAssembly.Instance(m.helper, { k: { memory: m.kmem }, u: { memory: umem } }).exports
    : { copy_in: copyIn, copy_out: copyOut, user_len: () => umem.buffer.byteLength };
  const kernel = new WebAssembly.Instance(m.kernel, {
    env: { memory: m.kmem },
    host: {
      copy_in: helper.copy_in,
      copy_out: helper.copy_out,
      user_len: helper.user_len,
      copy_in_js: copyIn,
      copy_out_js: copyOut,
      terminate: (task) => port.post({ op: "terminate", task, at: clock() }),
      exit_now: () => { throw new Exit(); },
    },
  });
  // Every instance starts with the linker's one stack and thread-local
  // block: give this one its own before it runs anything.
  kernel.exports.__stack_pointer.value = m.stackTop;
  kernel.exports.__wasm_init_tls(m.tls);
  kernel.exports.k_cpu_init(m.task);
  const prog = new WebAssembly.Instance(m.prog, {
    env: { memory: umem },
    lazyos: {
      syscall: kernel.exports.syscall,
      syscall_js: (nr, a, b, c) => kernel.exports.syscall(nr, a, b, c),
    },
    host: { now: clock },
  });
  port.post({ op: "ready", task: m.task, at: clock() });
  const [mode, batches, per, a, b] = m.run;
  const startedAt = clock();
  try {
    const value = prog.exports.run(mode, batches, per, a, b);
    const endedAt = clock();
    // Modes up to 9 are measurements: their value is a count of batches.
    const count = mode <= 9 && value > 0 && value <= 4096 ? Math.floor(value) : 0;
    const samples = Array.from(new Float64Array(umem.buffer, prog.exports.samples(), count));
    kernel.exports.k_exit();
    port.post({ op: "done", task: m.task, value, samples, startedAt, endedAt });
  } catch (e) {
    if (e instanceof Exit) {
      port.post({ op: "exited", task: m.task, at: clock() });
    } else if (kernel.exports.k_in_kernel()) {
      // The trap was inside a syscall: the kernel's locks are still held, so
      // this is a kernel panic and there is nothing to clean up with.
      port.post({ op: "trap", task: m.task, error: "kernel trap: " + String(e) });
    } else {
      port.post({ op: "trap", task: m.task, error: String(e) });
      kernel.exports.k_exit();
    }
  }
}

port.on(start);
port.post({ op: "hello" });
