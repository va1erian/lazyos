// One Worker of the kernel: an instance of the kernel module on the run's
// shared memory. The boot Worker calls `lazyos_start`, which boots to the
// kernel suite; a task's Worker (stage WA2, a Worker per task) points its
// stack at the task's kernel stack and calls `lazyos_thread`, which waits
// for the task's turn. Only one Worker runs at a time: the others are parked
// on a word of kernel memory (`kernel/src/arch/wasm/threads.rs`). The
// module's `lazyos` imports are the machine
// (`kernel/src/platform/web/host.rs`).
//
// Every message a running Worker sends carries a number from the run's one
// counter, taken while it holds the CPU, so the runner can put the console
// lines of all Workers back in the order they were written.

import { parentPort, workerData } from "node:worker_threads";
import { getRandomValues } from "node:crypto";

const { module, memory, counter, epoch, role, slot, frame, generation, firstCase } = workerData;

/** Thrown by the `exit` import: unwinds the kernel and ends the run. */
class Exit extends Error {
  constructor(code) {
    super(`exit ${code}`);
    this.code = code;
  }
}

/** Thrown by `take_turn`: this Worker's task is gone. */
class Leave extends Error {}

const words = new Int32Array(memory.buffer);
const sequence = new Int32Array(counter);
// A private word to sleep on: nothing ever notifies it, so a wait lasts its
// timeout (an idle CPU waiting for its next tick, never a poll).
const idle = new Int32Array(new SharedArrayBuffer(4));

/** Send `message` in the run's order. */
function post(message) {
  message.seq = Atomics.add(sequence, 0, 1);
  parentPort.postMessage(message);
}

/** A word of the shared memory, by its byte address. */
const index = (addr) => (addr >>> 0) >>> 2;

const imports = {
  env: { memory },
  lazyos: {
    console_write(ptr, len) {
      const bytes = new Uint8Array(memory.buffer, ptr >>> 0, len >>> 0);
      // `Buffer.from` copies: the shared bytes may change once this returns.
      post({ op: "out", text: Buffer.from(bytes).toString("utf8") });
    },
    now_ns: () => process.hrtime.bigint() - epoch,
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
    first_case: () => firstCase,
    take_turn(turn, frame, generationWord, generation) {
      // In the host, not the kernel: a Worker woken for another frame (a
      // notify wakes every waiter on the word) or retired meanwhile must
      // not run kernel code on a stack that may be another task's now.
      const at = index(turn);
      const mine = frame | 0;
      const gen = index(generationWord);
      const stale = () => Atomics.load(words, gen) !== (generation | 0);
      for (;;) {
        if (stale()) throw new Leave("left");
        const now = Atomics.load(words, at);
        if (now === mine) {
          if (Atomics.compareExchange(words, at, mine, 0) !== mine) continue;
          // A turn taken just as the slot moved on was the new task's (its
          // frame may sit where this one did): give it back and leave.
          if (!stale()) return;
          Atomics.compareExchange(words, at, 0, mine);
          Atomics.notify(words, at);
          throw new Leave("left");
        }
        // Returns at once if the word no longer holds `now`: no wake is lost.
        Atomics.wait(words, at, now);
      }
    },
    notify32(addr) {
      Atomics.notify(words, index(addr));
    },
    start_thread(slot, frame, generation) {
      post({ op: "start", slot: slot >>> 0, frame: frame >>> 0, generation: generation >>> 0 });
    },
    end_thread(slot) {
      post({ op: "end", slot: slot >>> 0 });
    },
  },
};

try {
  const instance = new WebAssembly.Instance(module, imports);
  if (role === "boot") {
    instance.exports.lazyos_start();
  } else {
    // The task's stack grows down from its fresh frame (`exec`'s contexts
    // sit at the top of the kernel stack).
    instance.exports.__stack_pointer.value = frame;
    instance.exports.lazyos_thread(slot, frame, generation);
  }
  post({ op: "returned", slot });
} catch (error) {
  if (error instanceof Exit) {
    post({ op: "exit", code: error.code });
  } else if (error instanceof Leave) {
    // Unordered: a Worker that leaves does not hold the CPU.
    parentPort.postMessage({ op: "left", role, slot });
  } else {
    post({ op: "trap", error: String((error && error.stack) || error) });
  }
}
