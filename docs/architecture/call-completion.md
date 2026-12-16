# Call completions: one wait for every call in flight

Design note for issue #725. Code: `kernel/src/ipc/channels/completion.rs`
(the queue and the doorbell), `kernel/src/ipc/waitset/wait.rs` (the park
bound), `kernel/src/ipc/syscalls.rs` (`CALL_CHECK` and
`CALL_DRAIN`), `user/src/messenger/endpoint.rs` (`await_reply_now`) and
`user/src/messenger_async/future.rs` + `executor.rs` (the real `Pending`
futures). Tests: `kernel/src/tests/completion_suite.rs` (correctness and
soak, including cancel and peer death).

The state before (#716's compromise): `user/src/messenger_async.rs` was
async-shaped but every leaf future parked the task in the kernel
(`OP_CALL_AWAIT`), so several calls could be *in flight* but a loop could not
stay responsive while one was pending; a UI solved it with workers and a
cross-thread waker (`xui-app/src/backend/wakeup.rs`), which works but costs a
thread, a `Send` copy of the state and a per-thread service handle table.

## The pieces

**A per-task completion queue.** Every terminal transition of every call
`record`s its transaction in the *caller's* queue: a reply, the call's own
deadline (a wait's timer expiry, `expire_transaction`), a cancel the caller
issued, the peer closing its side, a served poll the callee never answered.
The queue is one bounded ring per task slot (64 entries, oldest dropped —
a dropped entry only costs a wake the doorbell no longer reports; the
caller's own await still finds the terminal state), and `forget_task`
clears the dying slot's entry so a reused slot inherits nothing.

**One doorbell in the wait set.** The queue's doorbell is a notification
object (`ipc::waitset::kernel::Kind::Calls`, opened with the `DOORBELL` op)
the task holds as one wait-set item; `record` signals it beside its direct
wake of a task parked in `await_reply`. The whole point of the shape: a
loop's set holds its window endpoints, its descriptors and this one item,
and *every* call in flight rides along — no per-call item, no
overflow-to-poll strategy. (Until issue #1047 E5 this was the `WAIT_CALLS`
flag of the removed `wait_any` op.)

**Two ops.**

* `CALL_CHECK`: a terminal transaction's outcome **now**, without the park
  `CALL_AWAIT` is (`-EAGAIN` while open). Nothing is consumed for a pending
  transaction; a terminal one is consumed exactly as `await_reply` would.
* `CALL_DRAIN`: up to `buf_cap/8` finished transaction ids off the queue,
  oldest first.

**Deadlines the caller never parked on.** A call whose caller waits on the
doorbell alone would never see its deadline fire (expiry lives in
`await_reply`). A wait set holding the task's own call-completion doorbell
therefore bounds its park by the earliest deadline of all of the task's
still-pending calls (`completion::caller_deadline_ns`, one registry pass per
park), and on a timed-out park expires the due ones
(`completion::expire_due_calls`) — the same accounting `expire_transaction`
does — which signals the doorbell, so the rescan reports it. A raced reply
still wins. This is the one place the design differs from "the doorbell is
free": the scan is O(open transactions of all channels) for a task with
calls pending; a set without the doorbell pays nothing.

## The userspace shape

`messenger_async::Call`'s poll returns a real
[`Poll::Pending`](core::task::Poll::Pending): it checks with `CALL_CHECK`
and is Pending until the transaction is terminal. It tracks its transaction
in a small registry (`future::pending`); the `Executor`'s and `block_on`'s
idle park is a wait set holding only the call-completion doorbell
(`executor.rs`, `park_pending`), made at the first park and kept for the
process, so any number of calls in flight cost one item. `Selector` parks
on one set holding its receives' endpoints and the same doorbell, and a
ready call's poll resolves instead of parking.

The same doorbell is what lets a UI loop drop the worker for a quick call:
`park_client` adds the call-completion doorbell beside its epoll set, begins calls with
`CALL_BEGIN`, and drains completed transactions (`CALL_DRAIN` + `CALL_CHECK`)
on the tick the wake reports. That integration is the staged follow-up
(the workers stay for the genuinely long operations: prompts, installs,
pastes); the pieces it needs are all here.

## Not done here

* The transaction itself keeps its reply bytes until the caller's own
  `CALL_CHECK`/`CALL_AWAIT` consumes them — completions carry ids, not
  bytes, so a slow drain does not grow the kernel heap per call.
* No wall-clock composition beyond the deadline handling above; a wait
  that wants timers passes its own nanosecond deadline to the wait set.
