// The wait for a task's turn (stage WA2, `kernel/src/arch/wasm/threads.rs`):
// a Worker parked at `frame` sleeps on its slot's turn word until the word
// names that frame, then takes it (the word goes back to 0). It runs in the
// host, not the kernel: a notify wakes every Worker waiting on the word,
// and one woken for another frame, or retired meanwhile (its slot's
// generation moved on), must not run kernel code on a stack that may be
// another task's by now. `turn.test.mjs` is its self-test.

/** Thrown when the Worker's task is gone: the Worker ends. */
export class Leave extends Error {}

/**
 * Wait on `words[at]` until it holds `mine`, then swap it to 0 and return.
 * Throws `Leave` once `stale()` says the slot moved on, giving back a turn
 * taken in that instant (it was the new task's: its frame may sit where
 * this one did).
 */
export function takeTurn(words, at, mine, stale) {
  for (;;) {
    if (stale()) throw new Leave("left");
    const now = Atomics.load(words, at);
    if (now === mine) {
      if (Atomics.compareExchange(words, at, mine, 0) !== mine) continue;
      if (!stale()) return;
      Atomics.compareExchange(words, at, 0, mine);
      Atomics.notify(words, at);
      throw new Leave("left");
    }
    // Returns at once if the word no longer holds `now`: no wake is lost.
    Atomics.wait(words, at, now);
  }
}
