# `os.lazy.mqueue.v1`

Interface id: `0x8be23a24503aae6a`

POSIX message queues by name (`docs/architecture/message-queues.md`): the
ones `mq_open` of a C library opens. A message sent here is received by a
Linux program that has the queue open, and the other way round.

The kernel itself serves this interface
(`docs/architecture/kernel-services.md`): it answers as the calling task.
The mode of a queue says who may receive from it (read) and send to it
(write), and only its owner removes it. Each call names the queue and is
judged by itself; nothing is opened.

A name is 1 to 255 bytes with no `/` and no NUL, and is not `.` or `..`:
what `mq_open` is given, without the leading slash. Queues live in memory
until they are removed or the system stops, messages and all, and what they
may hold counts towards their owner's share from the start.

Two native programs need none of this: a channel between them, or a topic,
has no name to guess and no size to run out of.

Refusals are the standard error field with a Linux errno: `ENOENT`,
`EEXIST`, `EACCES`, `EPERM`, `EINVAL`, `ENAMETOOLONG`, `EAGAIN` and
`ETIMEDOUT` as said below, `EMSGSIZE` for a message that is too long,
`EMFILE` when the owner's queues take too much or are 64, `ENOSPC` when the
system has 256. A call that waits answers `EINTR` when a signal ends the wait,
and `Create` answers `EAGAIN` to a disk driver that calls while a filesystem
waits for a disk.

## Methods

| Method | Id | Kind | Signature |
|---|---|---|---|
| Create | 420340861 | sync | `(name: String, mode: U32, capacity: U32, message_size: U32) -> ()` |
| List | 220805025 | sync | `(after: String) -> (names: Array<String>)` |
| Stat | 1399291575 | sync | `(name: String) -> (info: QueueInfo)` |
| Send | 1921914063 | sync | `(name: String, priority: U32, data: Bytes, wait_ms: U32) -> ()` |
| Receive | 780284994 | sync | `(name: String, wait_ms: U32) -> (priority: U32, data: Bytes)` |
| Remove | 564498461 | sync | `(name: String) -> ()` |

## Service

- Served under the registry name `os.lazy.mqueue`; registered once.

## Scopes, deadlines and retries

| Method | Scope interface | Scope id | Deadline | Retry |
|---|---|---|---|---|
| Create | this interface | - | 20000 ms | never |
| List | this interface | - | 20000 ms | safe |
| Stat | this interface | - | 20000 ms | safe |
| Send | this interface | - | 20000 ms | never |
| Receive | this interface | - | 20000 ms | never |
| Remove | this interface | - | 20000 ms | never |

## struct `QueueInfo`

- `capacity: U32`
- `message_size: U32`
- `waiting: U32`
- `mode: U32`
- `uid: U32`
- `gid: U32`
