// A program's way into the kernel (stage WA2c, `kernel/src/arch/wasm/preempt.rs`):
// before its Worker runs any kernel code (a call, or the return from
// `_start`), it must hold the CPU again. The deadline timer may have taken
// the CPU from it in its code, and its task may even have been reaped since,
// its kernel stack freed and handed to another task. So the wait happens
// here, in the host, before the kernel's frames touch that stack: the
// kernel is entered only by a Worker holding the CPU, whose task is alive.
// `enter.test.mjs` is its self-test.

import { Leave, takeTurn } from "./turn.mjs";

/** `preempt.rs`'s per-slot states: taken in its code, and taken then
 * parked at its gate for its turn. */
const TAKEN = 1;
const NOTICED = 2;

/** `preempt.rs`'s `tag`, as the signed word a BigInt64Array holds. */
const tag = (generation, low) => BigInt.asIntN(64, (BigInt(generation >>> 0) << 32n) | BigInt(low));

/**
 * Hold the CPU as task `slot`'s Worker, of slot generation `generation`:
 * at once if it still does (`USER` names it: no tick was taken in its
 * code), else once the scheduler picks the frame it was taken at. `big`
 * and `words` view the kernel's memory; `at` holds the byte addresses the
 * kernel gave (`enter_words`): `user`, and the per-slot arrays `state`,
 * `takenAt`, `turn` and `generation`. Throws `Leave` when the task is gone.
 */
export function enterKernel(big, words, at, slot, generation) {
  const me = tag(generation, slot + 1);
  const user = at.user >>> 3;
  if (Atomics.compareExchange(big, user, me, 0n) === me) return;
  const state = (at.state >>> 3) + slot;
  const taken = tag(generation, TAKEN);
  const gen = (at.generation >>> 2) + slot;
  const stale = () => Atomics.load(words, gen) !== (generation | 0);
  for (;;) {
    if (Atomics.compareExchange(big, state, taken, tag(generation, NOTICED)) === taken) {
      const frame = Atomics.load(words, (at.takenAt >>> 2) + slot);
      takeTurn(words, (at.turn >>> 2) + slot, frame, stale);
      return;
    }
    if (stale()) throw new Leave("left");
    // Not taken, or given back in its code (`resume_in_code`), or the
    // timer is between its swap of `USER` and its mark: a few
    // instructions.
    if (Atomics.compareExchange(big, user, me, 0n) === me) return;
  }
}
