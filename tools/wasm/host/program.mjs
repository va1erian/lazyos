// A task's program on its Worker (stage WA2b, `kernel/src/arch/wasm/program.rs`):
// the kernel asks, from the task's own Worker, for its module to be
// compiled and run; the program's memory is its own, and the kernel reaches
// it only through the `user_*` imports below, on this Worker. Every offset
// and length from the kernel is checked against the memory as it is now (a
// grow detaches the old buffer, so views are made per call).
//
// Two kinds of program (`libs/wasmprog`): a native one defines its memory
// and imports `lazyos.syscall` only; a WASI one (stage WA4a) imports a
// shared memory, made here with the limits the kernel read from it, and the
// WASI preview 1 functions, each bound to the kernel's `wasi_<name>`
// export. Every import is entered as the gate is: once this Worker holds
// the CPU. Instantiation is program code (a WASI module's start function
// runs then), so it happens in `start_program`, as the program, never in
// `load_program`.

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
// What `user_append` answers when the memory cannot grow (`u64::MAX`).
const NONE = 0xffff_ffff_ffff_ffffn;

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
/** The kernel waits the loader routed a WASI program's `memory.atomic`
 * instructions to (`libs/wasmprog/src/waits.rs`, stage WA4b). */
const WAITS = new Set(["atomic_wait32", "atomic_wait64", "atomic_notify"]);

/** The kernel export a WASI import is bound to, or null: the module the
 * kernel checked imports nothing else (`libs/wasiabi`), and the loader
 * added only its waits. */
export function wasiExport(module, name) {
  if (module === "wasi_snapshot_preview1") return `wasi_${name}`;
  if (module === "wasi" && name === "thread-spawn") return "wasi_thread_spawn";
  if (module === "lazyos" && WAITS.has(name)) return `lazyos_${name}`;
  return null;
}

/**
 * The import object of `module`: the gate and (WASI) the preview 1
 * functions, each `gated` around the kernel's export, and the memory
 * `shared`. An import the kernel does not export is left out, so the
 * instance does not link.
 */
export function bindImports(module, exports, shared, gated) {
  const imports = {};
  const put = (from, name, value) => {
    imports[from] ??= {};
    imports[from][name] = value;
  };
  for (const { module: from, name, kind } of WebAssembly.Module.imports(module)) {
    if (kind === "memory" && from === "env" && name === "memory" && shared) {
      put(from, name, shared);
      continue;
    }
    if (kind !== "function") continue;
    const target = from === "lazyos" && name === "syscall" ? "syscall" : wasiExport(from, name);
    if (target !== null && typeof exports[target] === "function") {
      put(from, name, gated(exports[target]));
    }
  }
  return imports;
}

export function programImports(memory, kernel, note, enter, share = () => {}) {
  // The compiled module, until `drop_program`; its instance once it runs.
  let compiled = null;
  let program = null;
  // The program's memory: a WASI program's from `load_program` on, a
  // native one's once it is instantiated.
  let own = null;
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
  const bytes = () => (own ? own.buffer : null);
  /** `fn`, entered once this Worker holds the CPU. */
  const gated = (fn) => (...args) => {
    enter();
    inCall = true;
    const result = fn(...args);
    inCall = false;
    return result;
  };
  /** Whether `[at, at + len)` is inside `buffer`. */
  const inside = (buffer, at, len) => buffer !== null && at + len <= buffer.byteLength;

  /**
   * Run `body` (program code) on a new instance of the compiled module on
   * `own`: 0 when it returned, 1 when it did not instantiate, 2 when it
   * trapped. Instantiating runs the module's start function, which for a
   * thread of a WASI program finds its memory filled already.
   */
  function run(body) {
    running = true;
    let ran;
    let linked = false;
    try {
      const imports = bindImports(compiled, kernel().exports, own, gated);
      program = new WebAssembly.Instance(compiled, imports);
      linked = true;
      if (own === null) {
        own = program.exports.memory;
        owned = own.buffer.byteLength;
      }
      body(program.exports);
      ran = 0;
    } catch (error) {
      if (passes(error)) throw error;
      if (!linked && (error instanceof WebAssembly.LinkError || error instanceof TypeError)) {
        note(`wasm: the program did not instantiate: ${error}\n`);
        ran = 1;
      } else if (trapped(error)) {
        note(`wasm: trap: ${String(error.message || error)}\n`);
        ran = 2;
      } else {
        throw error;
      }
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
  }

  const imports = {
    load_program(ptr, len, wasi, min, max) {
      compiled = null;
      program = null;
      own = null;
      // A copy: compiling from shared memory the kernel may reuse is unsafe.
      const code = new Uint8Array(memory.buffer, ptr >>> 0, len >>> 0).slice();
      try {
        compiled = new WebAssembly.Module(code);
        if (wasi !== 0) {
          own = new WebAssembly.Memory({ initial: min >>> 0, maximum: max >>> 0, shared: true });
          owned = own.buffer.byteLength;
        }
        return 0;
      } catch (error) {
        if (passes(error)) throw error;
        compiled = null;
        own = null;
        note(`wasm: the program did not compile: ${error}\n`);
        return 1;
      }
    },
    start_program() {
      if (!compiled) {
        enter();
        return 1;
      }
      return run((exports) => exports._start());
    },
    share_program(slot) {
      // A thread of this program (WA4b): its Worker runs this module on
      // this memory (`adopt`, through the runner, in the run's order).
      if (compiled && own) share(slot >>> 0, compiled, own);
    },
    start_thread_program(tid, arg) {
      if (!compiled || !own) {
        enter();
        return 1;
      }
      return run((exports) => exports.wasi_thread_start(tid | 0, arg | 0));
    },
    drop_program() {
      // However it ended: the memory goes now, and the Worker, recycled for
      // the next task (`workers.mjs`), cannot reach this program's memory.
      compiled = null;
      program = null;
      own = null;
      owned = 0;
    },
    user_bytes: () => BigInt(own ? own.buffer.byteLength : 0),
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
      if (!own) return 1;
      const target = Number(BigInt.asUintN(64, want));
      const have = own.buffer.byteLength;
      // Grown by the program itself: the break cannot move over its bytes.
      if (have > owned) return 1;
      if (target <= have) return 0;
      try {
        own.grow(Math.ceil((target - have) / 65536));
        owned = own.buffer.byteLength;
        return 0;
      } catch {
        // Past the module's declared maximum.
        return 1;
      }
    },
    user_append(want) {
      // A copy at the end of a memory the program grows itself (WA4b):
      // one `grow`, atomic against the program's own on any thread, whose
      // old size is where the new bytes start. `owned` stays: these bytes
      // are the kernel's, not a break's.
      if (!own) return NONE;
      const bytes = BigInt.asUintN(64, want);
      if (bytes === 0n || bytes % 65536n !== 0n) return NONE;
      try {
        return BigInt(own.grow(Number(bytes / 65536n))) * 65536n;
      } catch {
        // Past the memory's maximum.
        return NONE;
      }
    },
  };
  /** This Worker's next task is a thread of the program compiled as
   * `module` on `memory`, shared by its creator's Worker. */
  function adopt(module, memory) {
    compiled = module;
    program = null;
    own = memory;
    owned = own.buffer.byteLength;
  }
  return { imports, live: () => running, adopt };
}
