// A task's program on its Worker (stage WA2b, `kernel/src/arch/wasm/program.rs`):
// the kernel asks, from the task's own Worker, for its module to be
// compiled and run; the program's memory is its own, and the kernel reaches
// it only through the `user_*` imports below, on this Worker. Every offset
// and length from the kernel is checked against the memory as it is now (a
// grow detaches the old buffer, so views are made per call).

import { Leave } from "./turn.mjs";

/** Whether `error` must pass through a program's frames untouched: this
 * Worker leaving its wait. (`kernel.mjs` throws it only when no program's
 * frames are on the stack; the run's end blocks instead of unwinding.) */
const passes = (error) => error instanceof Leave;

/** Whether `error` is a trap of WebAssembly code (the program's, or the
 * kernel's under it; the kernel tells them apart). A stack overflow is a
 * `RangeError` in V8 and an `InternalError` ("too much recursion") in
 * SpiderMonkey (Firefox), a class of its own that only Firefox has: read
 * as anything else, the gate probe's overflow (`probe.rs`) stopped the
 * kernel there. */
export const trapped = (error) =>
  error instanceof WebAssembly.RuntimeError ||
  error instanceof RangeError ||
  (error instanceof Error && error.name === "InternalError");

/** A page, and its 32-bit words. */
const PAGE = 4096;
const WORDS = PAGE / 4;

/**
 * Sync a buffer copy (`kernel/src/ipc/shared/copies/sync.rs`): `pages` is
 * the copy in the program's memory, `kernel` the kernel's memory, where
 * the `count` frame addresses at byte `frames` each, plus `offset`, name
 * one page of the buffer. A push copies each page that differs to its
 * frame and returns 1 if one did (else 0); a pull copies every frame to
 * its page and returns 0.
 */
export function syncPages(pages, kernel, frames, count, offset, push) {
  const list = new BigUint64Array(kernel, frames >>> 0, count);
  let changed = 0;
  for (let page = 0; page < count; page++) {
    const at = Number(BigInt.asUintN(32, list[page] + BigInt(offset)));
    const frame = new Int32Array(kernel, at, WORDS);
    const mine = pages.subarray(page * WORDS, (page + 1) * WORDS);
    if (!push) {
      mine.set(frame);
      continue;
    }
    let word = 0;
    while (word < WORDS && frame[word] === mine[word]) word++;
    if (word < WORDS) {
      frame.set(mine);
      changed = 1;
    }
  }
  return changed;
}

/**
 * The program side of one kernel instance: `kernel()` returns that
 * instance, `note` writes a line to the console, and `enter()` returns
 * once this Worker holds the CPU (`enter.mjs`), called before the program
 * enters the kernel. Gives the `imports` and `live()`, whether a program's
 * frames are on this Worker's stack now.
 */
export function programImports(memory, kernel, note, enter) {
  let program = null;
  // The memory's size as the kernel's `sbrk` left it (or as it started):
  // a memory past it grew by the program's own `memory.grow`.
  let owned = 0;
  // Whether the program's frames are on this Worker's stack (`_start` runs).
  let running = false;
  // Whether this Worker holds the CPU for a call the program made: set once
  // `enter` let it in, cleared when the kernel returns. A trap under the
  // call (the probe's stack overflow, `probe.rs`) leaves it set, so the
  // return from `_start` does not wait for a CPU it already holds.
  let inCall = false;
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
        // The one import: the kernel instance's gate and nothing else of
        // it, entered once this Worker holds the CPU.
        const gate = kernel().exports.syscall;
        program = new WebAssembly.Instance(module, {
          lazyos: {
            syscall(nr, a1, a2, a3, a4, a5, a6) {
              enter();
              inCall = true;
              const result = gate(nr, a1, a2, a3, a4, a5, a6);
              inCall = false;
              return result;
            },
          },
        });
        owned = program.exports.memory.buffer.byteLength;
        return 0;
      } catch (error) {
        if (passes(error)) throw error;
        note(`wasm: the program did not instantiate: ${error}\n`);
        return 1;
      }
    },
    start_program() {
      if (!program) {
        enter();
        return 1;
      }
      running = true;
      let ran;
      try {
        program.exports._start();
        ran = 0;
      } catch (error) {
        if (passes(error) || !trapped(error)) throw error;
        note(`wasm: trap: ${String(error.message || error)}\n`);
        ran = 2;
      } finally {
        // Its frames are off the stack; the kernel still reads its memory
        // (the growth it made itself is charged) before `drop_program`.
        running = false;
      }
      // Back into the kernel's frames, which only a Worker holding the CPU
      // may run (it still does if a call trapped under it).
      if (!inCall) enter();
      inCall = false;
      return ran;
    },
    drop_program() {
      // However it ended: the memory goes now, and the Worker, recycled for
      // the next task (`workers.mjs`), cannot reach this program's memory.
      program = null;
      owned = 0;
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
    user_sync(va, frames, count, offset, push) {
      const to = bytes();
      [va, count] = [va >>> 0, count >>> 0];
      if (!inside(to, va, count * PAGE) || va % PAGE !== 0) return 2;
      return syncPages(new Int32Array(to, va, count * WORDS), memory.buffer, frames, count, offset, push !== 0);
    },
    user_grow(want) {
      if (!program) return 1;
      const target = Number(BigInt.asUintN(64, want));
      const have = program.exports.memory.buffer.byteLength;
      // Grown by the program itself: the break cannot move over its bytes.
      if (have > owned) return 1;
      if (target <= have) return 0;
      try {
        program.exports.memory.grow(Math.ceil((target - have) / 65536));
        owned = program.exports.memory.buffer.byteLength;
        return 0;
      } catch {
        // Past the module's declared maximum.
        return 1;
      }
    },
  };
  return { imports, live: () => running };
}
