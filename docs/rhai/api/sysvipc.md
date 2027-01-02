# `sys::sysvipc`

The Rhai module for the Messenger interface `os.lazy.sysvipc.v1`. Wire-level reference: [os.lazy.sysvipc.v1](../../idl/os.lazy.sysvipc.v1.md).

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

## Functions

### `list(kind, from)`

`List(kind: ObjectKind, from: U32) -> (objects: Array<ObjectInfo>, next: U32)`

The objects of a kind whose place in the system's table is `from` or
later, whatever their modes say, and where to go on; `next` is 0 after the
last.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `kind` | `ObjectKind` | string (`ObjectKind` variant) |
| `from` | `U32` | int |

Returns a map:

| Name | IDL type | Script value |
|---|---|---|
| `objects` | `Array<ObjectInfo>` | array of map (`ObjectInfo`) |
| `next` | `U32` | int |

```rhai
let result = sys::sysvipc::list(kind, from);
```

### `describe(kind, id)`

`Describe(kind: ObjectKind, id: I32) -> (info: ObjectInfo)`

What the object is.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `kind` | `ObjectKind` | string (`ObjectKind` variant) |
| `id` | `I32` | int |

Returns `info`: `ObjectInfo` (map (`ObjectInfo`)).

```rhai
let result = sys::sysvipc::describe(kind, id);
```

### `hand_over(kind, id, uid, gid, mode)`

`HandOver(kind: ObjectKind, id: I32, uid: U32, gid: U32, mode: U32) -> ()`

Give the object another owner, group and mode.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `kind` | `ObjectKind` | string (`ObjectKind` variant) |
| `id` | `I32` | int |
| `uid` | `U32` | int |
| `gid` | `U32` | int |
| `mode` | `U32` | int |

Returns `()`.

```rhai
let result = sys::sysvipc::hand_over(kind, id, uid, gid, mode);
```

### `remove(kind, id)`

`Remove(kind: ObjectKind, id: I32) -> ()`

Take the object away. Calls that wait for it end with `EIDRM`. A segment
that is mapped stays until nobody has it, but its key finds it no more.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `kind` | `ObjectKind` | string (`ObjectKind` variant) |
| `id` | `I32` | int |

Returns `()`.

```rhai
let result = sys::sysvipc::remove(kind, id);
```

### `open_segment(key, size, mode, how)`

`OpenSegment(key: I32, size: U64, mode: U32, how: OpenMode) -> (id: I32)`

The id of the segment with `key`, which must have `size` bytes at least,
or of a new one of that size, all zero. Key 0 always makes one. `mode` is
the permission bits of a new one, as they are (no umask), and of an
existing one what the caller wants to do with it.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `key` | `I32` | int |
| `size` | `U64` | int |
| `mode` | `U32` | int |
| `how` | `OpenMode` | string (`OpenMode` variant) |

Returns `id`: `I32` (int).

```rhai
let result = sys::sysvipc::open_segment(key, size, mode, how);
```

### `stat_segment(id)`

`StatSegment(id: I32) -> (info: SegmentInfo)`

What the segment is.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `id` | `I32` | int |

Returns `info`: `SegmentInfo` (map (`SegmentInfo`)).

```rhai
let result = sys::sysvipc::stat_segment(id);
```

### `read_segment(id, offset, length)`

`ReadSegment(id: I32, offset: U64, length: U32) -> (data: Bytes)`

Up to `length` bytes (at most 16384) from `offset`; fewer at the end.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `id` | `I32` | int |
| `offset` | `U64` | int |
| `length` | `U32` | int |

Returns `data`: `Bytes` (blob).

```rhai
let result = sys::sysvipc::read_segment(id, offset, length);
```

### `write_segment(id, offset, data)`

`WriteSegment(id: I32, offset: U64, data: Bytes) -> ()`

Put `data` (at most 16384 bytes) at `offset`. It must fit.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `id` | `I32` | int |
| `offset` | `U64` | int |
| `data` | `Bytes` | blob |

Returns `()`.

```rhai
let result = sys::sysvipc::write_segment(id, offset, data);
```

### `open_queue(key, mode, how)`

`OpenQueue(key: I32, mode: U32, how: OpenMode) -> (id: I32)`

The id of the message queue with `key`, or of a new one, as
`OpenSegment`.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `key` | `I32` | int |
| `mode` | `U32` | int |
| `how` | `OpenMode` | string (`OpenMode` variant) |

Returns `id`: `I32` (int).

```rhai
let result = sys::sysvipc::open_queue(key, mode, how);
```

### `stat_queue(id)`

`StatQueue(id: I32) -> (info: QueueInfo)`

What the queue is.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `id` | `I32` | int |

Returns `info`: `QueueInfo` (map (`QueueInfo`)).

```rhai
let result = sys::sysvipc::stat_queue(id);
```

### `set_queue_capacity(id, capacity)`

`SetQueueCapacity(id: I32, capacity: U32) -> ()`

Say how many bytes the queue holds: 16384 at most (`EPERM`
beyond), as it does when new.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `id` | `I32` | int |
| `capacity` | `U32` | int |

Returns `()`.

```rhai
let result = sys::sysvipc::set_queue_capacity(id, capacity);
```

### `send(id, message_type, data, wait_ms)`

`Send(id: I32, message_type: U64, data: Bytes, wait_ms: U32) -> ()`

Put a message of 8192 bytes at most in the queue. `message_type` is 1 or more.
While there is no room (the capacity, or 1024 messages) the call waits
`wait_ms` (at most 10000), then answers `ETIMEDOUT`; with 0 it answers
`EAGAIN` at once.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `id` | `I32` | int |
| `message_type` | `U64` | int |
| `data` | `Bytes` | blob |
| `wait_ms` | `U32` | int |

Returns `()`.

```rhai
let result = sys::sysvipc::send(id, message_type, data, wait_ms);
```

### `receive(id, select, message_type, wait_ms)`

`Receive(id: I32, select: Selection, message_type: U64, wait_ms: U32) -> (message_type: U64, data: Bytes)`

Take a message out of the queue. While there is none that will do the call
waits `wait_ms` (at most 10000), then answers `ETIMEDOUT`; with 0 it
answers `ENOMSG` at once. `message_type` says nothing with `Any`.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `id` | `I32` | int |
| `select` | `Selection` | string (`Selection` variant) |
| `message_type` | `U64` | int |
| `wait_ms` | `U32` | int |

Returns a map:

| Name | IDL type | Script value |
|---|---|---|
| `message_type` | `U64` | int |
| `data` | `Bytes` | blob |

```rhai
let result = sys::sysvipc::receive(id, select, message_type, wait_ms);
```

### `open_semaphores(key, count, mode, how)`

`OpenSemaphores(key: I32, count: U32, mode: U32, how: OpenMode) -> (id: I32)`

The id of the semaphore set with `key`, which must have `count` semaphores
at least, or of a new one of that many (1 to 250), all zero, as
`OpenSegment`.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `key` | `I32` | int |
| `count` | `U32` | int |
| `mode` | `U32` | int |
| `how` | `OpenMode` | string (`OpenMode` variant) |

Returns `id`: `I32` (int).

```rhai
let result = sys::sysvipc::open_semaphores(key, count, mode, how);
```

### `read_semaphores(id)`

`ReadSemaphores(id: I32) -> (semaphores: Array<Semaphore>, operated_at: U64)`

The semaphores of the set, and when a call last changed or passed one, in
Unix seconds.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `id` | `I32` | int |

Returns a map:

| Name | IDL type | Script value |
|---|---|---|
| `semaphores` | `Array<Semaphore>` | array of map (`Semaphore`) |
| `operated_at` | `U64` | int |

```rhai
let result = sys::sysvipc::read_semaphores(id);
```

### `set_semaphores(id, first, values)`

`SetSemaphores(id: I32, first: U32, values: Array<U32>) -> ()`

Give the semaphores from `first` on these values, 32767 at most. What was
to be taken back of them is forgotten.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `id` | `I32` | int |
| `first` | `U32` | int |
| `values` | `Array<U32>` | array of int |

Returns `()`.

```rhai
let result = sys::sysvipc::set_semaphores(id, first, values);
```

### `operate(id, operations, wait_ms)`

`Operate(id: I32, operations: Array<Operation>, wait_ms: U32) -> ()`

Do all the operations (1 to 100), in order, or none. While they cannot be
done the call waits `wait_ms` (at most 10000), then answers `ETIMEDOUT`;
with 0 it answers `EAGAIN` at once. `EFBIG` for a semaphore the set does
not have, and `ERANGE` when a value would leave its range.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `id` | `I32` | int |
| `operations` | `Array<Operation>` | array of map (`Operation`) |
| `wait_ms` | `U32` | int |

Returns `()`.

```rhai
let result = sys::sysvipc::operate(id, operations, wait_ms);
```

## Types

### `ObjectInfo`

What every object has.

| Name | IDL type | Script value |
|---|---|---|
| `id` | `I32` | int |
| `key` | `I32` | int |
| `mode` | `U32` | int |
| `uid` | `U32` | int |
| `gid` | `U32` | int |
| `creator_uid` | `U32` | int |
| `creator_gid` | `U32` | int |
| `changed` | `U64` | int |

```rhai
let value = sys::sysvipc::new_object_info();
```

### `SegmentInfo`

A shared memory segment. The times are Unix seconds, and 0 before the
first.

| Name | IDL type | Script value |
|---|---|---|
| `size` | `U64` | int |
| `attached` | `U32` | int |
| `creator_pid` | `U32` | int |
| `last_pid` | `U32` | int |
| `attached_at` | `U64` | int |
| `detached_at` | `U64` | int |
| `removed` | `Bool` | bool |

```rhai
let value = sys::sysvipc::new_segment_info();
```

### `QueueInfo`

A message queue, and how full it is.

| Name | IDL type | Script value |
|---|---|---|
| `messages` | `U32` | int |
| `bytes` | `U32` | int |
| `capacity` | `U32` | int |
| `last_sender` | `U32` | int |
| `last_receiver` | `U32` | int |
| `sent_at` | `U64` | int |
| `received_at` | `U64` | int |

```rhai
let value = sys::sysvipc::new_queue_info();
```

### `Semaphore`

| Name | IDL type | Script value |
|---|---|---|
| `value` | `U32` | int |
| `pid` | `U32` | int |
| `waiting_rise` | `U32` | int |
| `waiting_zero` | `U32` | int |

```rhai
let value = sys::sysvipc::new_semaphore();
```

### `Operation`

| Name | IDL type | Script value |
|---|---|---|
| `index` | `U32` | int |
| `change` | `I32` | int |
| `undo` | `Bool` | bool |

```rhai
let value = sys::sysvipc::new_operation();
```

### `ObjectKind`

A string; the constants of this module are:

- `OBJECT_KIND_SEGMENT` = `"Segment"`
- `OBJECT_KIND_QUEUE` = `"Queue"`
- `OBJECT_KIND_SEMAPHORES` = `"Semaphores"`

`OBJECT_KIND` is the array of all of them.

### `OpenMode`

A string; the constants of this module are:

- `OPEN_MODE_EXISTING` = `"Existing"`
- `OPEN_MODE_CREATE` = `"Create"`
- `OPEN_MODE_CREATE_NEW` = `"CreateNew"`

`OPEN_MODE` is the array of all of them.

### `Selection`

A string; the constants of this module are:

- `SELECTION_ANY` = `"Any"`
- `SELECTION_EXACT` = `"Exact"`
- `SELECTION_EXCEPT` = `"Except"`
- `SELECTION_LOWEST_UP_TO` = `"LowestUpTo"`

`SELECTION` is the array of all of them.

## See also

- [Messenger APIs for Rhai](index.md)
- [msg: Messenger from Rhai](../msg.md)
- [os.lazy.sysvipc.v1 on the wire](../../idl/os.lazy.sysvipc.v1.md)
