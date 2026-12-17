// One CPU: this Worker instantiates the kernel module on its own memory and
// calls `lazyos_start`, which boots to the kernel suite. The module's
// `lazyos` imports are the machine (`kernel/src/platform/web/host.rs`):
// the console, the clocks, entropy, an idle sleep and the run's end.

import { parentPort, workerData } from "node:worker_threads";
import { getRandomValues } from "node:crypto";

/** Thrown by the `exit` import: unwinds the kernel and ends the run. */
class Exit extends Error {
  constructor(code) {
    super(`exit ${code}`);
    this.code = code;
  }
}

const started = process.hrtime.bigint();
// A private word to sleep on: nothing ever notifies it, so a wait lasts its
// timeout (an idle CPU waiting for its next tick, never a poll).
const idle = new Int32Array(new SharedArrayBuffer(4));
let memory;

const imports = {
  lazyos: {
    console_write(ptr, len) {
      const bytes = new Uint8Array(memory.buffer, ptr, len);
      parentPort.postMessage({ op: "out", text: Buffer.from(bytes).toString("utf8") });
    },
    now_ns: () => process.hrtime.bigint() - started,
    wall_seconds: () => BigInt(Math.floor(Date.now() / 1000)),
    random_u64() {
      const word = new BigUint64Array(1);
      getRandomValues(word);
      return BigInt.asIntN(64, word[0]);
    },
    sleep(ns) {
      const ms = Number(ns) / 1e6;
      if (ms > 0) Atomics.wait(idle, 0, 0, ms);
    },
    exit(code) {
      throw new Exit(code);
    },
    first_case: () => workerData.firstCase,
  },
};

try {
  const instance = new WebAssembly.Instance(workerData.module, imports);
  memory = instance.exports.memory;
  instance.exports.lazyos_start();
  parentPort.postMessage({ op: "returned" });
} catch (error) {
  if (error instanceof Exit) {
    parentPort.postMessage({ op: "exit", code: error.code });
  } else {
    parentPort.postMessage({ op: "trap", error: String(error && error.stack || error) });
  }
}
