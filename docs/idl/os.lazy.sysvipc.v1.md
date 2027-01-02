# `os.lazy.sysvipc.v1`

Interface id: `0x9f37162778fcc479`

System V IPC (`docs/architecture/sysv-ipc.md`): the shared memory segments,
message queues and semaphore sets that `shmget`, `msgget` and `semget` of a C
library find by a number. Both sides use the same objects: what is written,
sent or counted here is there for a Linux program at once, and the other way
round.

The kernel itself serves this interface
(`docs/architecture/kernel-services.md`): it answers as the calling task,
and a call may do exactly what the same Linux call may do from that task. The
mode of an object says who may read it (read a segment, receive, look) and
who may change it (write a segment, send, change a semaphore). Only its owner,
its creator and root give it away or remove it. Objects live until they are
removed or the system stops, and one user may have 64 of each kind.

Two native programs need none of this: a `Buffer` is memory for both, a
channel carries messages, and neither has a number to guess.

Refusals are the standard error field with a Linux errno: `EINVAL` for an id
without an object and for a bad size or argument, `ENOENT`, `EEXIST`,
`EACCES`, `EPERM`, `ENOSPC` when the caller or the system has as many as it
may, `ENOMEM`, `EAGAIN` and `ETIMEDOUT` as said below, `EIDRM` when the object
was removed during the call, and `EINTR` when a signal ended a wait.

## Methods

| Method | Id | Kind | Signature |
|---|---|---|---|
| List | 220805025 | sync | `(kind: ObjectKind, from: U32) -> (objects: Array<ObjectInfo>, next: U32)` |
| Describe | 582948360 | sync | `(kind: ObjectKind, id: I32) -> (info: ObjectInfo)` |
| HandOver | 260987018 | sync | `(kind: ObjectKind, id: I32, uid: U32, gid: U32, mode: U32) -> ()` |
| Remove | 564498461 | sync | `(kind: ObjectKind, id: I32) -> ()` |
| OpenSegment | 1413511538 | sync | `(key: I32, size: U64, mode: U32, how: OpenMode) -> (id: I32)` |
| StatSegment | 898446408 | sync | `(id: I32) -> (info: SegmentInfo)` |
| ReadSegment | 417376486 | sync | `(id: I32, offset: U64, length: U32) -> (data: Bytes)` |
| WriteSegment | 1263452677 | sync | `(id: I32, offset: U64, data: Bytes) -> ()` |
| OpenQueue | 103600548 | sync | `(key: I32, mode: U32, how: OpenMode) -> (id: I32)` |
| StatQueue | 570125118 | sync | `(id: I32) -> (info: QueueInfo)` |
| SetQueueCapacity | 1278486142 | sync | `(id: I32, capacity: U32) -> ()` |
| Send | 1921914063 | sync | `(id: I32, message_type: U64, data: Bytes, wait_ms: U32) -> ()` |
| Receive | 780284994 | sync | `(id: I32, select: Selection, message_type: U64, wait_ms: U32) -> (message_type: U64, data: Bytes)` |
| OpenSemaphores | 1075050302 | sync | `(key: I32, count: U32, mode: U32, how: OpenMode) -> (id: I32)` |
| ReadSemaphores | 1918164554 | sync | `(id: I32) -> (semaphores: Array<Semaphore>, operated_at: U64)` |
| SetSemaphores | 523048192 | sync | `(id: I32, first: U32, values: Array<U32>) -> ()` |
| Operate | 435158591 | sync | `(id: I32, operations: Array<Operation>, wait_ms: U32) -> ()` |

## Service

- Served under the registry name `os.lazy.sysvipc`; registered once.

## Scopes, deadlines and retries

| Method | Scope interface | Scope id | Deadline | Retry |
|---|---|---|---|---|
| List | this interface | - | 20000 ms | safe |
| Describe | this interface | - | 20000 ms | safe |
| HandOver | this interface | - | 20000 ms | never |
| Remove | this interface | - | 20000 ms | never |
| OpenSegment | this interface | - | 20000 ms | never |
| StatSegment | this interface | - | 20000 ms | safe |
| ReadSegment | this interface | - | 20000 ms | safe |
| WriteSegment | this interface | - | 20000 ms | never |
| OpenQueue | this interface | - | 20000 ms | never |
| StatQueue | this interface | - | 20000 ms | safe |
| SetQueueCapacity | this interface | - | 20000 ms | never |
| Send | this interface | - | 20000 ms | never |
| Receive | this interface | - | 20000 ms | never |
| OpenSemaphores | this interface | - | 20000 ms | never |
| ReadSemaphores | this interface | - | 20000 ms | safe |
| SetSemaphores | this interface | - | 20000 ms | never |
| Operate | this interface | - | 20000 ms | never |

## struct `ObjectInfo`

- `id: I32`
- `key: I32`
- `mode: U32`
- `uid: U32`
- `gid: U32`
- `creator_uid: U32`
- `creator_gid: U32`
- `changed: U64`

## struct `SegmentInfo`

- `size: U64`
- `attached: U32`
- `creator_pid: U32`
- `last_pid: U32`
- `attached_at: U64`
- `detached_at: U64`
- `removed: Bool`

## struct `QueueInfo`

- `messages: U32`
- `bytes: U32`
- `capacity: U32`
- `last_sender: U32`
- `last_receiver: U32`
- `sent_at: U64`
- `received_at: U64`

## struct `Semaphore`

- `value: U32`
- `pid: U32`
- `waiting_rise: U32`
- `waiting_zero: U32`

## struct `Operation`

- `index: U32`
- `change: I32`
- `undo: Bool`

## enum `ObjectKind`

- Segment, Queue, Semaphores

## enum `OpenMode`

- Existing, Create, CreateNew

## enum `Selection`

- Any, Exact, Except, LowestUpTo
