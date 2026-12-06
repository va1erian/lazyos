# Event rings and wait sets: delivery without polling

Design note for issue #1047. Status: **proposed**, nothing below is built.
It replaces the topic doorbell (`Bell`, [`../messenger.md`](../messenger.md)
section 7.2.1), the one-shot `wait_any` op ([wait-any.md](wait-any.md)) and
the system-wide `epoll` wake ([wait-signals.md](wait-signals.md)) with three
pieces: a kernel **notification** object, a persistent kernel **wait set**,
and per-subscription **event rings** between `messengerd` and each subscriber.
The performance sweep of 2026-12-06 (`docs/perf/sweep-2026-12-06/ipc.md`,
`scheduler.md`, `apps.md`) is the evidence for the problems in the first
section.

## The problem

Messenger already avoids polling on its own paths: a call parks on the
`MESSENGER` queue and is woken by task (`notify_task`), handoff gives the CPU
to the woken peer, `wait_any` parks on up to eight items, call completions
ring one doorbell, and a topic subscription can have a bell. What remains is
structural, and each piece shows up as a user-visible poll or stall:

1. **The bell is edge-triggered and its re-arm can be lost.** The broker rings
   once and re-arms only when the owner's `NextEvent` finds the queue empty
   (`libs/topicsbroker/src/broker.rs`, `rung`). A drain poll that expires
   before `messengerd` serves it is read as "empty" by the client
   (`user/src/messenger/topics_client.rs`); the stale request is served later,
   its reply fails delivery, and `rung` stays set: the subscription never
   rings again. An empty poll gets no reply at all, so the client cannot tell
   "empty" from "missed". Any re-arm that rides on a round trip has this
   shape.
2. **Draining costs one synchronous call per event** through a single-threaded
   broker that every client reaches over one aliased channel (queue cap 64,
   `kernel/src/ipc/channels.rs`). A burst of N events to S subscribers costs
   S x (N + 1) broker turns; under load callers get `EAGAIN`, and
   `xui_app::fabric::Follow` then forgets the subscription for 2 s.
3. **`wait_any` is rebuilt on every call and capped at 8 items.** Each call
   copies the items in, registers each on its source and drops every
   registration on return. An xui app with more than four windows (two
   handles each) falls back to a 10 ms poll
   (`xui-app/src/backend/event_loop.rs`). The kernel's own sources (raw input,
   display keys, `AF_INET`, child exit, one descriptor, call completions) are
   a fixed bitmask in the ABI, so each new source costs an ABI bit.
4. **`epoll` wakes everyone.** `epoll_wait` parks with no recorded interest
   (`kernel/src/task/pollwait.rs`, `wait_any_ns`), so every pipe, socket,
   pty or eventfd event in the system wakes every `epoll` waiter, each of
   which re-polls its whole interest list. WebKit, webd and every
   `ENDPOINT_FD` user pay it.
5. **Frameworks cannot add a source, so they poll.** The xui backend parks
   only on its windows, so the shell drains the compositor on a 30 ms
   heartbeat (issue #1034); LazyRAD forms poll subscriptions every 50 ms;
   `xuid` polls its theme and layout feeds every 250 ms. These break the
   AGENTS.md rule "never poll on a timer" because the plumbing to obey it is
   missing.
6. **Nothing tells the broker a subscriber died.** A dead subscription is
   reaped only when its bell is rung into a closed channel, and a bell already
   rung is not rung again (section 7.2 of `messenger.md` admits the leak).

## Goals and non-goals

- One wake per burst, never one per event; no round trip to re-arm.
- Readiness is **level**: "there is work" is a fact the waiter can re-check
  in its own memory, so no ordering of wake and check can lose it.
- One wait primitive for native and Linux waiters, with no item cap beyond a
  metered quota, and wakes that reach only the waiters of the source that
  changed.
- Event QoS (`latest`, `buffered(N)`, `reliable`, `conflate`), filters,
  retained values, tenant budgets and topic ACLs stay in `messengerd` exactly
  as they are. The kernel learns no topic semantics.
- Not a goal: a kernel-side broker, cross-machine delivery, or changing the
  request/reply path.

## Piece 1: the notification object

A small kernel object: a 64-bit **pending** word and a list of watchers
(wait sets, piece 2).

| Op | Effect |
|---|---|
| `notify_create(flags)` | a new object; the creator gets a handle with `SIGNAL` and `WAIT` rights |
| `notify_signal(h, bits)` | `pending \|= bits`; if `pending` went from 0 to non-zero, mark every watcher ready |
| `notify_take(h)` | returns `pending` and clears it (atomic exchange) |
| `notify_peek(h)` | returns `pending` without clearing |

It travels as a Messenger object like `Channel<I>` and `Buffer`: a new MIDL
field type `Notify`, with rights the sender may only narrow (a subscriber
hands the broker a `SIGNAL`-only end and keeps `WAIT`). `notify_signal` on an
object whose last `WAIT` holder is gone returns `EPIPE`, which is how a
producer learns its consumer died (problem 6).

Why not `eventfd`: [endpoint-fd.md](endpoint-fd.md) rejected an eventfd
doorbell for endpoints because a counter of signals drifts from the queue it
stands for. Here the object is never the truth: readiness is the ring's
state (piece 3), and the bits are a sticky hint that something changed. A
waiter always re-checks the ring after `notify_take`, and a signal that lands
between that check and the park leaves `pending` set, so the park returns at
once. Why not a one-way message (the NIC rings' `Notify`): a message is a
queue slot, an allocation and a broker syscall per ring, it counts against
the 64-deep queue, and two rings of the same burst are two messages; a
notification coalesces for free.

The kernel's fixed doorbells become notification objects the kernel owns and
hands out: `input_notify()` (raw input and display keys), `inet_notify()`,
`child_notify()`, and the call-completion queue's doorbell. That removes the
bitmask from the ABI (problem 3) and lets any of them sit in a wait set.

**Signalling from interrupt context.** A driver's bottom half may signal
(input, NIC). `notify_signal` sets `pending` with an atomic OR; marking
watchers ready takes the wait set's lock, which is a lock-ordered leaf (no
lock is taken under it, interrupts off while held), so it is safe from the
deferred-interrupt context that already wakes tasks today. It never runs
inside an `irq_window` poll point.

## Piece 2: the wait set

A persistent, per-process kernel object (a handle; not transferable) holding
**items**, each a `(source, token)` pair, and a **ready list** of tokens.

| Op | Effect |
|---|---|
| `waitset_create()` | a new, empty set |
| `waitset_add(ws, source, token, interest)` | register: the source keeps a watcher entry `(ws, token)` |
| `waitset_modify(ws, token, interest)` / `waitset_remove(ws, token)` | change or drop one item |
| `waitset_wait(ws, out, max, deadline)` | park until the ready list is non-empty or the deadline passes; copy out up to `max` `(token, readiness)` pairs |

Sources: endpoints (inbox non-empty or peer closed), notification objects
(`pending != 0`), descriptors (anything `fd_poll` understands, so sockets,
pipes, ptys, eventfds, endpoint fds), pending calls through the completion
notification, and child exit through `child_notify`.

**Wake path.** When a source becomes ready it walks its own watcher list
(usually one or two entries), appends each token to its set's ready list if
it is not already there, and wakes the set's waiter. Cost is proportional to
the watchers of *that* source; nothing scans the system or the set. This is
Linux's `ep_poll_callback` shape.

**Level semantics, one mode.** `waitset_wait` re-checks each listed token's
source before reporting it and drops tokens that are no longer ready, so a
token is reported while its source is ready and the caller consumes with the
normal operation (`try_recv`, `read`, `notify_take`, `await_reply`). There is
no edge-triggered or one-shot mode; `EPOLLET` and `EPOLLONESHOT` (piece 4)
are emulated in the `epoll` layer on top.

**Limits and metering.** Items per set and sets per process come from
`kernel/src/limits.rs` (start with 1024 items and 16 sets, charged to the
process like handles). A watcher entry is allocated at `add`, never on the
wake path. Closing a source removes its watchers; closing the set removes
its items from every source. A wait never allocates.

**Lock order.** Source lock (for example `CHANNELS`, a pipe's lock), then the
set's ready-list lock, then the task table for the wake. `waitset_wait` takes
the ready-list lock, then each listed source's state through its existing
readiness check with the ready-list lock *released* (the check may take the
source lock), then retakes it to park. A wake between release and park finds
the token re-added and the waiter not yet parked; the park re-checks the
ready list under the lock, so it is not lost.

**What it replaces.** `wait_any` (op 19) becomes a thin library call over a
per-thread set while callers move, then is removed; its op number stays
reserved (the ABI table only grows). Interrupt-off cost drops from "register
every item every call" to "copy out the ready list".

## Piece 3: event rings for topic subscriptions

A subscriber that can map memory receives events through a single-producer,
single-consumer ring in a `Buffer` it creates, with `messengerd` as the
producer:

```text
Subscribe(filter, qos, ring: Ring<Events>, notify: Notify) -> (subscription: U64)
Kick(subscription: U64) -> () oneway
ring Events : events producer=server doorbell=notify
```

**Layout `events`.** The `frames` layout of `libs/framering` generalised:
the header already records `slot_bytes`; the subscriber picks it (256 B to
4 KiB) and the slot count (16 to 256) at subscribe time. A slot holds the
event's sequence number, flags, topic length, topic and payload. The header
keeps `head` (producer), `tail` (consumer), `armed` (consumer wants a wake)
and a new `stalled` flag (producer has events it could not place). All of
`framering`'s hostile-peer rules carry over: each side keeps its own index in
private memory, reads the peer's index and every length exactly once, and
poisons the ring on a nonsense value.

**Delivery.** The broker keeps its per-subscription queue and applies QoS,
filters and budgets there, unchanged. After each turn it moves what fits from
the queue into the ring, then, if `armed` was set (exchange to 0), signals
the notification. If the ring is full it sets `stalled` and leaves the rest
queued, where `latest`, `conflate` and `buffered(N)` keep doing their job.

**Consuming.** The subscriber's wait set holds the notification. On a wake it
reads slots until `tail == head`, arms, and checks once more before parking
(the `framering` arm-and-recheck rule). If it finds `stalled` set after
draining, it clears it and sends one `Kick`; the broker refills on that turn.
A drain is zero syscalls; a burst is one wake and at most one `Kick`.

**Events larger than a slot.** The broker writes a slot with the `OVERSIZE`
flag and the sequence number only; the subscriber fetches the body with
`NextEvent(subscription, sequence)`, the one place a pull remains. Events are
capped by `MAX_PARCEL_BYTES` (1 MiB) as today; most topics are well under a
slot.

**Reliable QoS.** The ack is the consumer's `tail`: the broker commits every
sequence below it when it next reads the header (on a `Kick` or its next
delivery turn), so `Ack` calls go away. Delivery stays best-effort after
peer death, as section 7.2 allows.

**Death and reaping.** A `notify_signal` that returns `EPIPE` tells the
broker the subscriber is gone; it unsubscribes and returns the tenant's
budget at once (problem 6). A subscriber that never arms is never signalled
and costs the broker one ring write per event.

**Memory.** The ring is the subscriber's memory, charged to it like any
buffer, not to the broker's tenant budget. The default (16 slots of 1 KiB plus
the header page) is 20 KiB per subscription; a tenant's 32 subscriptions cost
640 KiB at most.

**What it replaces.** The `Bell` method and its channel, `rung`, the
drain-by-poll loop in `user::central::Feed` and `xui_app::fabric::Follow`,
and `Ack`. `NextEvent` stays only as the oversize fetch. Clients reach the
broker for control calls only (subscribe, unsubscribe, publish, `Kick`), so
the shared 64-deep channel stops being on the delivery path (problem 2).

## Piece 4: `epoll` on the wait set

A Linux `epoll` instance becomes a wait set whose items are descriptors.
`epoll_ctl` maps to `add`/`modify`/`remove`, `epoll_wait` to `waitset_wait`,
and the descriptor's existing poll hooks register watchers instead of the
unkeyed `notify_poll()` calls on the shared `POLL` queue (eventfd, unix
sockets, inet sockets; `kernel/src/ipc/{eventfd,unix}.rs`,
`ipc/inet/sock.rs`). `EPOLLET` is "report a token once per transition":
the set clears the token after reporting it and only the next 0-to-ready
transition re-adds it. `EPOLLONESHOT` disables the item after one report.
Plain `poll` and `select` keep the keyed `POLL` queue they use today.
This fixes problem 4 for every Linux program without touching them.

## Piece 5: frameworks and the rule

The value lands only when the long-lived loops use it:

- **xui backend** (`xui-app/src/backend/event_loop.rs`): one wait set per UI
  thread holding every window endpoint and input session, plus an API to add
  any notification, endpoint or descriptor and get a `Wake` event for it. The
  overflow poll goes away.
- **`fabric::Follow`, `central::Feed`**: subscribe with a ring and put the
  notification in the thread's set.
- **The shell** (#1034), **LazyRAD's `EventSource`**, **`xuid`'s theme and
  layout feeds**, **`inputd`'s config watch**, the terminal's settings: move
  to subscriptions in the set and drop their timers.
- **A lint**, `tools/sync/check_polls.py --ratchet` in the style of
  `check_adhoc.py`: flag a `Deadline::Poll` receive inside a loop paced by a
  timer, and `*_TICKS`/`*_MILLIS` constants used as a wait deadline in a
  service or app main loop, against a baseline that may only shrink.

## Measurements

Before and after, on the same accel and CPU count (`docs/perf/history.md`
columns):

- idle context switches per second on the desktop (`idle ctxsw/s`, 124 today
  on one CPU);
- publish-to-subscriber latency p50/p99 and events per second for a burst of
  1, 16 and 256 events to 1 and 8 subscribers (a new `msgbench` mode);
- `epoll_wait` wakes per useful event under LazyWeb+ (a kernel counter);
- input-to-shell latency for the Start key (shell `UP` to menu `UI:RECT`).

## Tests

Kernel (correctness and stress, per AGENTS.md):

- notification: signal/take races across CPUs, sticky bits, rights
  narrowing on transfer, `EPIPE` after the last waiter closes, signal from
  the deferred-interrupt path; soak with millions of signals.
- wait set: add/modify/remove while another thread waits, source closed
  while ready, set closed while sources fire, level re-check drops stale
  tokens, deadline versus wake, quota exhaustion; soak with thousands of
  items and random readiness.
- `epoll` on the set: the existing `epoll` ABI fixtures, plus `EPOLLET` and
  `EPOLLONESHOT` cases.

Userspace:

- `libs/framering` (or the generalised ring crate): the `events` layout under
  the existing fuzz harness, hostile header values, oversize slots.
- `topicsbroker` host tests: ring delivery under each QoS, full ring and
  `stalled`/`Kick`, reliable commit by `tail`, reaping on `EPIPE`.
- Boot: the `messengerctl` topic conformance self-test passes on rings.

## Stages

| Stage | Content | Removes |
|---|---|---|
| E0 | notification object, MIDL `Notify` field type, kernel tests | |
| E1 | wait set, kernel sources as notifications, `wait_any` as a library shim | the doorbell bitmask in new code |
| E2 | `epoll` on the wait set | the system-wide `POLL` wake for `epoll` |
| E3 | `events` ring layout, broker delivery, `Feed`/`Follow` on rings | `Bell`, `rung`, `Ack`, drain polls |
| E4 | xui backend, LazyRAD, shell, `xuid` feeds, `inputd`, terminal on the set; poll lint | the timer polls of problem 5 |
| E5 | delete `wait_any` and the bell interface | the old paths (op numbers stay reserved) |

E0 to E2 are kernel work and get the stronger review AGENTS.md asks for (lock
order, interrupts-off stretches, user pointer validation, resource
exhaustion). E3 and E4 can proceed in parallel once E1 exists.

Until E3 lands, two stopgaps close problem 1: clear `rung` when a pulled
event's reply fails delivery, and have the broker answer a poll that finds
nothing with an explicit empty event.

## Open questions

- Should a notification carry more than one bit of meaning? The design uses
  bits only as a hint; a subscriber with several rings could use one object
  and one bit per ring, which saves wait-set items.
- Is a `stream` (byte) layout worth it for topics with very uneven event
  sizes, instead of fixed slots plus the oversize fetch?
- SMP: should the wake go to the CPU the waiter last ran on through the
  existing kick, and should the set record it?
- Can `ENDPOINT_FD` be retired once every Linux event loop that needs
  Messenger can hold a wait set through its `epoll` instance, or is it still
  the simplest bridge for `mio`?
