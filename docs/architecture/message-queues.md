# POSIX message queues

**What it is.** Queues with a name that programs send whole messages to, each
with a priority: `mq_open`, `mq_send`, `mq_receive`, `mq_notify`, `mq_unlink`.
The same queues are reached through Messenger (`os.lazy.mqueue.v1`).

**Key files**

| Path | Role |
|---|---|
| `kernel/src/ipc/mqueue.rs` | The queue: send, receive, waiting |
| `kernel/src/ipc/mqueue/names.rs` | The queues by name, who may use them, what they may take |
| `kernel/src/ipc/mqueue/notify.rs` | `mq_notify` |
| `kernel/src/process/linux/mqueue.rs` | The system calls 240 to 245 |
| `idl/mqueue.midl`, `kernel/src/ipc/kernel_services/mqueue.rs` | The Messenger interface ([kernel-services.md](kernel-services.md)) |
| `user/src/messenger/mqueue.rs` | The client for native programs |
| `kernel/src/tests/mqueue_suite/` | Tests and soaks |

## How it works

* **Order.** The highest priority first (0 to 32767), and the oldest first
  within one.
* **Waiting.** A send to a full queue and a receive from an empty one wait, until
  a time on the wall clock if the program gives one. Setting the clock moves the
  end of a wait within a second. A descriptor with `O_NONBLOCK` never waits.
  `poll`, `select` and `epoll` work on a queue's descriptor.
* **Who may use a queue** is its mode and owner, judged when it is opened: read
  to receive, write to send. Only the owner and root remove it.
* **How long it lives.** Until it is removed or the system stops, with the
  messages in it. Removing it takes the name; programs that have it open keep it.
* **How much.** 10 messages of 8192 bytes unless the maker says less: Linux's
  defaults, and its limits for programs without privilege. Here nobody gets
  more. A queue takes the room for all its messages from its owner's share
  (819200 bytes, as `RLIMIT_MSGQUEUE`) when it is made, until nobody has it open
  and it has no name. One user has 64 queues at most; over either, `mq_open`
  answers `EMFILE`. There are at most 256 queues in all (`ENOSPC`).
* **Being told.** `mq_notify` has one process at a time sent a signal, once, when
  a message comes to the empty queue and no receiver waits for it. It ends when
  the process is told, closes a descriptor of the queue, runs another program or
  dies.
* **Confined programs.** A sandbox's file rules cover queues as
  `/dev/mqueue/<name>`, so one without a rule for that path has none
  ([process-sandbox.md](process-sandbox.md)).

## Through Messenger

`os.lazy.mqueue.v1` makes, lists, looks at and removes queues, and sends and
receives by name. The kernel answers as the calling task with the functions the
system calls use, so a message sent by either side is received by the other, and
a caller gets nothing its own `mq_open` would refuse. There is nothing to open:
each call is judged by itself. A call waits 10 seconds at most and answers
`ETIMEDOUT`.

It is for a native program that talks to a Linux one. Two native programs have
channels and topics, which carry objects, need no name and can be waited on
together with everything else.

## What is missing

* `mq_notify` with `SIGEV_THREAD`. A C library has the kernel write to a netlink
  socket of its own for that, and there are none here, so the library's call
  fails.
* The `mqueue` filesystem: `/dev/mqueue` is not there to list. `List` and `Stat`
  of the interface tell the same.
* `mq_open` with more than 10 messages or 8192 bytes, whoever asks.
