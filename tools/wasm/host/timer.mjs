// The deadline timer's loop (stage WA2c, `kernel/src/arch/wasm/preempt.rs`):
// a Worker of its own calls the kernel's `wasm_preempt` and sleeps as it
// answers: a time, or "wait on the bell" while no program runs its code.
// `timer.test.mjs` is its self-test.

/** The answer's flag for "wait on the bell"; its low word is the bell's
 * value the kernel saw. */
export const WAIT = 1n << 63n;

/** What `wasm_preempt` answered: `{ bell }`, wait while the bell word holds
 * it, or `{ ms }`, sleep that long. */
export function decode(next) {
  const word = BigInt.asUintN(64, BigInt(next));
  if (word & WAIT) return { bell: Number(word & 0xffffffffn) | 0 };
  return { ms: Number(word) / 1e6 };
}

/**
 * Run the timer: `step()`, then sleep as it says, until `step` throws.
 * `words[at]` is the bell; `idle` a word nothing notifies, slept on for a
 * time. Never a poll: with no program in its code it waits on the bell
 * with no timeout.
 */
export function runTimer(step, words, at, idle) {
  for (;;) {
    const next = decode(step());
    if ("bell" in next) Atomics.wait(words, at, next.bell);
    else Atomics.wait(idle, 0, 0, next.ms);
  }
}
