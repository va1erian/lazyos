# Event rings and wait sets: delivery without polling

Design note for issue #1047. Status: **all stages built** (notification
objects, the MIDL `Notify` field, wait sets, the kernel's doorbells as
notifications: `kernel/src/ipc/notify.rs`, `kernel/src/ipc/waitset/`,
`libs/lazyos-sys/src/msg/waitset.rs`; event rings: `libs/eventring`, the
broker's `libs/topicsbroker` and `messengerd/sink.rs`, and every subscriber
runtime: `user::central`, xui's `fabric`, Rhai's `msg::subscribe`; the
loops on wait sets: `xui_app::park` under every window loop, `xuid`'s
`sources.rs`, `inputd`). The topic doorbell, `NextEvent`, the drain polls
and the feeds' timers are gone, and so is `wait_any` (op 19, removed in E5;
the number stays reserved). `epoll_wait` parks keyed to its own
descriptors (E2, built as keys rather than a set per instance: see Piece 4).
LazyRAD's
`EventSource` (in va1erian/lazyrad) still paces a form's subscriptions at
50 ms until its trait can hand the player a notification to park on.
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
- Event QoS (`latest`, `buffered(N)`), filters,
  retained values, tenant budgets and topic ACLs stay in `messengerd` exactly
  as they are. The kernel learns no topic semantics.
- Not a goal: a kernel-side broker, cross-machine delivery, or changing the
  request/reply path.

## Piece 1: the notification object

A small kernel object: a 64-bit **pending** word and a list of watchers
(wait sets, piece 2).

| Op (`messenger` op) | Effect |
|---|---|
| `notify_create()` (28) | a new object; the creator gets two handles, a **wait** end (`WAIT`) and a **signal** end (`SIGNAL`), both `TRANSFER` |
| `notify_signal(h, bits)` (29) | `pending \|= bits`; if `pending` went from 0 to non-zero, mark every watcher ready |
| `notify_take(h)` (30) | returns `pending` and clears it (all but `PEER_GONE`) |
| `notify_peek(h)` (30, flag `NOTIFY_PEEK`) | returns `pending` without clearing |
| `close_handle(h)` (35) | drops one end |

It travels as a Messenger object like `Channel<I>` and `Buffer`: a MIDL
field type `Notify` (object-list tag 3), which **moves** like a channel end.
Rather than rights the sender narrows, the two ends are two handles: a
subscriber keeps the wait end and moves the signal end to the broker. The
object counts its ends of each kind, handles and messages in flight alike.
`notify_signal` with no wait end left returns `EPIPE`, which is how a
producer learns its consumer died (problem 6); the last signal end going
sets bit 63, `PEER_GONE`, which stays set (a hang-up: a wait set reports the
item as `HANGUP`), which is how a consumer learns its producer died. A
message discarded unread releases the ends it carried.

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
hands out: `doorbell(kind)` (op 31) gives a wait end of the caller's raw
input, display keys, `AF_INET`, child exit or call-completion doorbell
(each only to the task that owns the source), with no `TRANSFER` right. The
kernel holds the signal end, drops it when the task goes (the wait end sees
`PEER_GONE`), and the object goes with its last wait end. That removes the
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

| Op (`messenger` op) | Effect |
|---|---|
| `waitset_create()` (32) | a new, empty set |
| `waitset_add(ws, source, token, interest)` (33) | register: the source keeps a watcher entry `(ws, token)` |
| `waitset_modify(ws, token, interest)` / `waitset_remove(ws, token)` (33) | change or drop one item |
| `waitset_wait(ws, out, max, deadline)` (34) | park until the ready list is non-empty or the deadline (absolute monotonic ns; a past one only looks) passes; copy out up to `max` 16-byte `(token, readiness)` records |

A control is a 32-byte block (`op`, source kind, source, token, interest);
readiness bits are `READABLE` 1, `WRITABLE` 2, `HANGUP` 4 and `ERROR` 8, the
last two always reported. Errors: `EEXIST` for a token already there,
`ENOENT` for an unknown one, `ENOSPC` past the item limit, `EMFILE` past
the per-task set limit, `EBADF` for a closed descriptor, `EACCES` for a
handle without the right (an endpoint item needs `CALL`, a notification
item its wait end).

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
`kernel/src/limits.rs` (1024 items and 64 sets, charged to the
process like handles). A watcher entry is allocated at `add`, never on the
wake path. Closing a source removes its watchers; closing the set removes
its items from every source. A wait never allocates.

**Lock order.** Source lock (for example `CHANNELS`, a pipe's lock), then the
notification table, then the set table, then the task table for the wake.
As built nothing is woken under any of them: a source returns the watchers
to mark, and marks (which wake) run with every lock dropped; a notification
end released under `CHANNELS` (a discarded message) defers its marks to the
end of the close. `waitset_wait` takes
the ready-list lock, then each listed source's state through its existing
readiness check with the ready-list lock *released* (the check may take the
source lock), then retakes it to park. A wake between release and park finds
the token re-added and the waiter not yet parked; the park re-checks the
ready list under the lock, so it is not lost.

**What it replaces.** `wait_any` (op 19): every caller moved to a set, then
the op was removed in E5 with its per-doorbell arming (`arm`/`disarm` of the
raw bus, the display keys, the `AF_INET` bell and the child bell) and the
descriptor-watcher bitmap; its op number stays reserved (`removed 3` in
`libs/lazyos-sys/abi/syscalls.abi`). A takeover of the `AF_INET` table
(another task attaching as `netd`) releases the old owner's `Inet` doorbell,
so the old `netd`'s set reports the item hung up. Interrupt-off cost drops from "register
every item every call" to "copy out the ready list".

## Piece 3: event rings for topic subscriptions

A subscriber that can map memory receives events through a single-producer,
single-consumer ring in a `Buffer` it creates, with `messengerd` as the
producer:

```text
Subscribe(filter, qos, depth, events: Ring<Events>, notify: Notify) -> (subscription: U64)
Kick(subscription: U64) -> () oneway
ring Events : events producer=server doorbell=notify
```

**Layout `events`** (`libs/eventring`, as built). A 4 KiB header page, then a
byte ring whose capacity is a power of two from 16 KiB to 1 MiB (16 KiB by
default) recorded in the header. A record is a 24-byte header (sequence,
publisher, flags, topic and payload lengths), the topic and the payload,
8-aligned, and may wrap. The header keeps `head` (producer), `tail`
(consumer), `armed` (consumer wants a wake) and `stalled` (producer has
events it could not place), each on its own cache line. The hostile-peer
rules of `libs/framering` carry over: each side keeps its own index in
private memory, reads the peer's index and every length exactly once, copies
a record out before it is used, and poisons the ring on a nonsense value.
Variable-length records instead of fixed slots let one 16 KiB ring hold
hundreds of small events or one large one without an oversize path.

**Delivery.** The broker keeps its per-subscription queue and applies QoS,
filters and budgets there, unchanged. After each turn it moves what fits from
the queue into the ring, then, if `armed` was set (exchange to 0), signals
the notification. If the ring is full it sets `stalled` and leaves the rest
queued, where `latest` and `buffered(N)` keep doing their job.

**Consuming.** The subscriber's wait set holds the notification. On a wake it
reads slots until `tail == head`, arms, and checks once more before parking
(the `framering` arm-and-recheck rule). If it finds `stalled` set after
draining, it clears it and sends one `Kick`; the broker refills on that turn.
A drain is zero syscalls; a burst is one wake and at most one `Kick`.

**Large events.** A published payload is capped at half the smallest ring
(`MAX_PAYLOAD`, 8 KiB with its topic), so every event fits once the ring is
drained and there is no pull path left: `NextEvent` is deleted.

**Commit.** An event leaves the broker's queue when it is written into the
ring; the consumer's `tail` only frees ring slots. Delivery stays at most
once, as section 7.2 says.

**Death and reaping.** A `notify_signal` that returns `EPIPE` tells the
broker the subscriber is gone; it unsubscribes and returns the tenant's
budget at once (problem 6). A subscriber that never arms is never signalled,
so after each turn the broker probes one subscription in turn with a
zero-bit signal (`Broker::probe`), which wakes nobody but fails once the
waiter is gone: a dead subscriber of a quiet topic is reaped within one round
of the table.

**Memory.** The ring is the subscriber's memory, charged to it like any
buffer, not to the broker's tenant budget. The default (16 KiB plus the
header page) is 20 KiB per subscription; a tenant's 32 subscriptions cost
640 KiB at most. The broker maps every ring it writes, which is why the
kernel's per-process buffer and handle tables grew (`limits.md`).

**What it replaced.** The `Bell` method and its channel, `rung`, the
drain-by-poll loop in `user::central::Feed` and `xui_app::fabric::Follow`,
and `NextEvent`. Clients reach the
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

As built, E2 reaches the same wake count with less machinery: `epoll_wait`
joins `poll` and `select` on the keyed `POLL` queue
(`kernel/src/task/pollwait.rs`) instead of becoming a wait set. Its empty
scan records the keys of each interest's objects plus its own instance's
(for `epoll_ctl`), and the kinds that used to wake every waiter now notify
under their own key: an eventfd, a unix listener, an inet socket (itself and,
once connected, its pair's two pipes; `Fd::poll_keys` carries three keys).
Only the terminal, files and a nested epoll stay unkeyed, and an interest
list that meets one, or holds more than 16 keys, wakes on everything as
before. `EPOLLET` keeps its freshness counters, which already report an edge
once per change. Tests: `poll_keyed_epoll` and its soak
(`kernel/src/tests/poll_keys_epoll.rs`).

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
  `check_locks.py`: it counts, per file, the `*POLL*` intervals (`_TICKS`,
  `_MILLIS`, `_MS`, `_NS`), the `Deadline::Poll` receives outside the client
  libraries that define them, and the `wait_any` calls, against a baseline
  that may only shrink (`tools/sync/poll_baseline.json`). A name is the
  signal: a poll that has a reason to stay (hardware with no interrupt, a
  remote clock, a retry cadence) keeps its entry; E5 takes `wait_any` to
  zero.

As built, a loop holds its set for its whole life and keeps it current each
pass: `xui_app::park` reconciles the wanted items against the set's members
(adding and removing only the difference), `user::messenger::waitset`'s
`EndpointSlot` follows an endpoint a peer hands out anew. Handle numbers are
reused with no generation, so a set can hold an object its owner closed while
the number already names a new one; the loops therefore take an item out of
the set where they close its handle (`xui_app::display::close`), and believe
a hang-up only when an item added afresh reports it again.

## Measurements

Before and after, on the same accel and CPU count (`docs/perf/history.md`
columns):

- idle context switches per second on the desktop (`idle ctxsw/s`, 124 today
  on one CPU);
- publish-to-subscriber latency p50/p99 and events per second for a burst of
  1, 16 and 256 events to 1 and 8 subscribers (a new `msgbench` mode);
- `epoll_wait` wakes per useful event (as built, E2 is checked by the keyed
  park suites rather than a counter: `poll_keyed_epoll*` assert that an
  epoll waiter wakes for its own objects and for nothing else);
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
  `stalled`/`Kick`, reaping on `EPIPE`.
- Boot: the `messengerctl` topic conformance self-test passes on rings.

## Stages

| Stage | Content | Removes |
|---|---|---|
| E0 | notification object, MIDL `Notify` field type, kernel tests | |
| E1 | wait set, kernel sources as notifications, `wait_any` as a library shim | the doorbell bitmask in new code |
| E2 | `epoll` on the wait set | the system-wide `POLL` wake for `epoll` |
| E3 | `events` ring layout, broker delivery, `Feed`/`Follow` on rings | `Bell`, `rung`, drain polls |
| E4 | xui backend, LazyRAD, shell, `xuid` feeds, `inputd`, terminal on the set; poll lint | the timer polls of problem 5 |
| E5 | delete `wait_any` and the bell interface | the old paths (op numbers stay reserved) |

E0 to E2 are kernel work and get the stronger review AGENTS.md asks for (lock
order, interrupts-off stretches, user pointer validation, resource
exhaustion). E3 and E4 can proceed in parallel once E1 exists.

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
