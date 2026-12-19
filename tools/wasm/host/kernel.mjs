// One Worker of the kernel: an instance of the kernel module on the run's
// shared memory. The boot Worker calls `lazyos_start`, which boots (to the
// kernel suite in a test kernel); a task's Worker (stage WA2, a Worker per
// task) points its stack at the task's kernel stack and calls
// `lazyos_thread`, which waits for the task's turn. Only one Worker runs at
// a time: the others are parked on a word of kernel memory
// (`kernel/src/arch/wasm/threads.rs`). The module's `lazyos` imports are the
// machine (`kernel/src/platform/web/host.rs`); `program.mjs` adds the ones a
// task's program needs (stage WA2b).
//
// A task's Worker is recycled: once its task is retired it leaves the wait
// (`Leave`), tells the runner it is idle, and runs the next task the runner
// hands it (`run`), on the same instance. Ending a Worker and starting a new
// one for every task (a spawn and exit soak starts thousands) now and then
// never brought the new one up in Node, which stopped the run.
//
// Every message a running Worker sends carries a number from the run's one
// counter, taken while it holds the CPU, so the runner can put the console
// lines of all Workers back in the order they were written.

import { clockNs, errorText, inNode, parent as parentPort, workerData } from "./port.mjs";
import { Leave, takeTurn } from "./turn.mjs";
import { programImports } from "./program.mjs";
import { enterKernel } from "./enter.mjs";
import { runTimer } from "./timer.mjs";

/** Frames of the gate's stack probe (`kernel/src/arch/wasm/probe.rs`):
 * 2048 in Node, whose Workers have a 4 MiB machine stack; fewer in a page,
 * whose Workers have less (Chrome's overflowed in `init` at 2048). Both
 * swept with `wasm_program_deep_call_soak`, a page in Chrome and in
 * Firefox while typed at: 8 frames pass, 1 stops the kernel, in both. */
const STACK_RESERVE = inNode ? 2048 : 512;

const {
  module,
  memory,
  counter,
  epoch,
  clock,
  role,
  slot,
  frame,
  generation,
  firstCase,
  ramdisk,
  top,
  bell,
  shared,
} = workerData;

const words = new Int32Array(memory.buffer);
const big = new BigInt64Array(memory.buffer);
const sequence = new Int32Array(counter);
// The run's clock floor (a page's Workers each read their own clock).
const lastNs = clock ? new BigInt64Array(clock) : null;
// Console text is decoded from a private copy: a decoder refuses shared bytes.
const decoder = new TextDecoder();
// A private word to sleep on: nothing ever notifies it, so a wait lasts its
// timeout (a task parked for good, the deadline timer). An idle CPU waits
// for its next tick on the input ring's bell instead (`wait32`), which the
// page rings.
const idle = new Int32Array(new SharedArrayBuffer(4));

/** Send `message` in the run's order. */
function post(message) {
  message.seq = Atomics.add(sequence, 0, 1);
  parentPort.postMessage(message);
}

/** A word of the shared memory, by its byte address. */
const index = (addr) => (addr >>> 0) >>> 2;

// The task this Worker runs, `generation << 32 | slot` (`self_task`); all
// ones for none (the boot Worker, the timer's).
let me = -1n;

/** Stop this Worker for good, its task gone: never unwound (a program's
 * frames may be under it, and its `catch_all` could catch an exception and
 * call the kernel without the CPU). Unordered: it does not hold the CPU. */
function stop() {
  parentPort.postMessage({ op: "dead", role, slot: Number(me & 0xffffffffn) });
  for (;;) Atomics.wait(idle, 0, 0);
}

// Where the kernel keeps the words a program's way into it reads
// (`enter_words`), once it said.
let enterAt = null;

/** Hold the CPU before this Worker's program enters the kernel
 * (`enter.mjs`), or stop if its task is gone. */
function enter() {
  try {
    enterKernel(big, words, enterAt, Number(me & 0xffffffffn), Number(me >> 32n));
  } catch (error) {
    if (error instanceof Leave) stop();
    throw error;
  }
}

// The program side of this Worker (WA2b): bound once the kernel instance
// exists (its `syscall` export is behind the program's one import).
const program = programImports(
  memory,
  () => instance,
  (text) => post({ op: "out", text }),
  enter,
  // A program and its memory for the Worker of its new thread `slot`.
  (slot, module, memory) => post({ op: "share", slot, module, memory }),
);

const imports = {
  env: { memory },
  lazyos: {
    console_write(ptr, len) {
      // `slice` copies: the shared bytes may change once this returns.
      const bytes = new Uint8Array(memory.buffer, ptr >>> 0, len >>> 0).slice();
      // Not streamed: the console is one stream written by whichever Worker
      // holds the CPU, so a decoder per Worker must not keep a half char.
      post({ op: "out", text: decoder.decode(bytes) });
    },
    now_ns: () => clockNs(epoch, lastNs),
    wall_seconds: () => BigInt(Math.floor(Date.now() / 1000)),
    random_u64() {
      const word = new BigUint64Array(1);
      globalThis.crypto.getRandomValues(word);
      return BigInt.asIntN(64, word[0]);
    },
    wait32(addr, value, ns) {
      // Woken early by a notify of the word (the page's input bell).
      const ms = Number(ns) / 1e6;
      if (ms > 0) Atomics.wait(words, index(addr), value | 0, ms);
    },
    // Where the screen and its damage map are, for the page
    // (`../web/screen.mjs`); in Node nobody looks.
    screen(base, width, height, dirty, count, pending) {
      const [at, map, flag] = [base >>> 0, dirty >>> 0, pending >>> 0];
      post({ op: "news", kind: "screen", base: at, width, height, dirty: map, words: count, pending: flag });
    },
    stack_reserve: () => STACK_RESERVE,
    // Where the input ring is, for the page (`../web/input.mjs`).
    input_ring(ring, slots) {
      post({ op: "news", kind: "input", ring: ring >>> 0, slots });
    },
    exit(code) {
      // The run ends here. Never unwound: a program's frames may be under
      // this call, and its `catch_all` would catch an exception and go on
      // calling a kernel that has stopped. The runner ends every Worker.
      post({ op: "exit", code });
      for (;;) Atomics.wait(idle, 0, 0);
    },
    first_case: () => firstCase,
    take_turn(turn, frame, generationWord, generation) {
      const gen = index(generationWord);
      const stale = () => Atomics.load(words, gen) !== (generation | 0);
      try {
        takeTurn(words, index(turn), frame | 0, stale);
      } catch (error) {
        if (!(error instanceof Leave) || !program.live()) throw error;
        // A retired task whose program's frames lie under this wait: `Leave`
        // must not unwind through them (a program's `catch_all` could catch
        // it and call the kernel without the CPU). The Worker stops here
        // for good and the runner ends it.
        // The slot of the task it runs now (`me`), not the one it started
        // with: a recycled Worker serves another slot by then.
        parentPort.postMessage({ op: "dead", role, slot: Number(me & 0xffffffffn) });
        for (;;) Atomics.wait(idle, 0, 0);
      }
    },
    notify32(addr) {
      Atomics.notify(words, index(addr));
    },
    start_thread(slot, frame, generation) {
      post({ op: "start", slot: slot >>> 0, frame: frame >>> 0, generation: generation >>> 0 });
    },
    end_thread(slot, kill) {
      post({ op: "end", slot: slot >>> 0, kill: kill !== 0 });
    },
    self_task: () => me,
    enter_words(user, state, takenAt, turn, generation) {
      enterAt = { user, state, takenAt, turn, generation };
    },
    start_timer(top, bell) {
      post({ op: "timer", top: top >>> 0, bell: bell >>> 0 });
    },
    ramdisk_len: () => (ramdisk ? ramdisk.byteLength : 0),
    ramdisk_read(dst, len) {
      const take = Math.min(len >>> 0, ramdisk ? ramdisk.byteLength : 0);
      new Uint8Array(memory.buffer, dst >>> 0, take).set(new Uint8Array(ramdisk, 0, take));
    },
    ...program.imports,
  },
};

let instance;

/** Run `enter`; true when it left its wait (`Leave`), free for another task. */
function guarded(enter, slot) {
  try {
    enter();
    post({ op: "returned", slot });
  } catch (error) {
    if (error instanceof Leave) {
      // Unordered: a Worker that leaves does not hold the CPU.
      parentPort.postMessage({ op: "left", role, slot });
      return true;
    }
    post({ op: "trap", error: errorText(error) });
  }
  return false;
}

/** Run task `slot` from its fresh context at `frame`; `shared` is the
 * program it runs a thread of, if it is one (WA4b). */
function thread(slot, frame, generation, shared) {
  me = (BigInt(generation >>> 0) << 32n) | BigInt(slot >>> 0);
  if (shared) program.adopt(shared.module, shared.memory);
  return guarded(() => {
    // The task's stack grows down from its fresh frame (`exec`'s contexts
    // sit at the top of the kernel stack).
    instance.exports.__stack_pointer.value = frame;
    instance.exports.lazyos_thread(slot, frame, generation);
  }, slot);
}

/** Idle from here on: the runner hands this Worker each next task. */
const serve = () =>
  parentPort.on("message", (task) => thread(task.slot, task.frame, task.generation, task.shared));

try {
  instance = new WebAssembly.Instance(module, imports);
} catch (error) {
  // A spare holds no task: one that failed is simply never ready.
  if (role !== "spare") post({ op: "trap", error: errorText(error) });
}
/** The deadline timer (WA2c, `kernel/src/arch/wasm/preempt.rs`): step,
 * then sleep as the step says, for good. */
function timer() {
  instance.exports.__stack_pointer.value = top;
  try {
    runTimer(() => instance.exports.wasm_preempt(), words, index(bell), idle);
  } catch (error) {
    post({ op: "trap", error: errorText(error) });
  }
}

if (instance && role === "timer") {
  timer();
} else if (instance && role === "boot") {
  guarded(() => instance.exports.lazyos_start(), slot);
} else if (instance && role === "spare") {
  // Started ahead of need: it joins the pool only once it is up, so one
  // that never comes up (Node, now and then) costs no task anything.
  parentPort.postMessage({ op: "ready", role });
  serve();
} else if (instance && thread(slot, frame, generation, shared)) {
  serve();
}
