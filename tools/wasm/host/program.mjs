// A task's program on its Worker (stage WA2b, `kernel/src/arch/wasm/program.rs`):
// the kernel asks, from the task's own Worker, for its module to be
// compiled and run; the program's memory is its own, and the kernel reaches
// it only through the `user_*` imports below, on this Worker. Every offset
// and length from the kernel is checked against the memory as it is now (a
// grow detaches the old buffer, so views are made per call).

import { Leave } from "./turn.mjs";

/** Thrown by the `exit` import: unwinds the kernel and ends the run. */
export class Exit extends Error {
  constructor(code) {
    super(`exit ${code}`);
    this.code = code;
  }
}

/** Whether `error` must pass through a program's frames untouched: the
 * run's end, or this Worker leaving for good. */
const passes = (error) => error instanceof Exit || error instanceof Leave;

/** Whether `error` is a trap of WebAssembly code (the program's, or the
 * kernel's under it; the kernel tells them apart). */
const trapped = (error) => error instanceof WebAssembly.RuntimeError || error instanceof RangeError;

/**
 * The program side of one kernel instance: `kernel()` returns that
 * instance, `note` writes a line to the console. Gives the `imports` and
 * `live()`, whether a program's frames are on this Worker's stack now.
 */
export function programImports(memory, kernel, note) {
  let program = null;
  /** The program's memory bytes now, or null. */
  const bytes = () => (program ? program.exports.memory.buffer : null);
  /** Whether `[at, at + len)` is inside `buffer`. */
  const inside = (buffer, at, len) => buffer !== null && at + len <= buffer.byteLength;

  const imports = {
    load_program(ptr, len) {
      program = null;
      // A copy: compiling from shared memory the kernel may reuse is unsafe.
      const code = new Uint8Array(memory.buffer, ptr >>> 0, len >>> 0).slice();
      try {
        const module = new WebAssembly.Module(code);
        // The one import, bound to the kernel instance's gate and nothing
        // else of it.
        program = new WebAssembly.Instance(module, {
          lazyos: { syscall: kernel().exports.syscall },
        });
        return 0;
      } catch (error) {
        if (passes(error)) throw error;
        note(`wasm: the program did not instantiate: ${error}\n`);
        return 1;
      }
    },
    start_program() {
      if (!program) return 1;
      try {
        program.exports._start();
        return 0;
      } catch (error) {
        if (passes(error) || !trapped(error)) throw error;
        note(`wasm: trap: ${String(error.message || error)}\n`);
        return 2;
      } finally {
        // However it ended: the Worker is recycled for the next task
        // (`workers.mjs`), which must not reach this program's memory.
        program = null;
      }
    },
    user_bytes: () => BigInt(program ? program.exports.memory.buffer.byteLength : 0),
    user_read(dst, src, len) {
      const from = bytes();
      [src, len] = [src >>> 0, len >>> 0];
      if (!inside(from, src, len)) return 1;
      new Uint8Array(memory.buffer, dst >>> 0, len).set(new Uint8Array(from, src, len));
      return 0;
    },
    user_write(dst, src, len) {
      const to = bytes();
      [dst, len] = [dst >>> 0, len >>> 0];
      if (!inside(to, dst, len)) return 1;
      new Uint8Array(to, dst, len).set(new Uint8Array(memory.buffer, src >>> 0, len));
      return 0;
    },
    user_grow(want) {
      if (!program) return 1;
      const target = Number(BigInt.asUintN(64, want));
      const have = program.exports.memory.buffer.byteLength;
      if (target <= have) return 0;
      try {
        program.exports.memory.grow(Math.ceil((target - have) / 65536));
        return 0;
      } catch {
        // Past the module's declared maximum.
        return 1;
      }
    },
  };
  return { imports, live: () => program !== null };
}
