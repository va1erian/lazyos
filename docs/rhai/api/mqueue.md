# `sys::mqueue`

The Rhai module for the Messenger interface `os.lazy.mqueue.v1`. Wire-level reference: [os.lazy.mqueue.v1](../../idl/os.lazy.mqueue.v1.md).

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

## Functions

### `create(name, mode, capacity, message_size)`

`Create(name: String, mode: U32, capacity: U32, message_size: U32) -> ()`

Make the queue `name`, owned by the caller, for `capacity` messages (1 to
10) of `message_size` bytes at most (1 to 8192). `mode` is its
permission bits (`0o777` at most), less the system's umask.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `name` | `String` | string |
| `mode` | `U32` | int |
| `capacity` | `U32` | int |
| `message_size` | `U32` | int |

Returns `()`.

```rhai
let result = sys::mqueue::create(name, mode, capacity, message_size);
```

### `list(after)`

`List(after: String) -> (names: Array<String>)`

The first names after `after` in byte order; an empty `after` starts from
the first of all. Ask again with the last one of an answer until an answer
is empty.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `after` | `String` | string |

Returns `names`: `Array<String>` (array of string).

```rhai
let result = sys::mqueue::list(after);
```

### `stat(name)`

`Stat(name: String) -> (info: QueueInfo)`

What the queue is.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `name` | `String` | string |

Returns `info`: `QueueInfo` (map (`QueueInfo`)).

```rhai
let result = sys::mqueue::stat(name);
```

### `send(name, priority, data, wait_ms)`

`Send(name: String, priority: U32, data: Bytes, wait_ms: U32) -> ()`

Put a message in the queue. Higher priorities (at most 32767) are received
first, and older messages first within one. While the queue is full the
call waits `wait_ms` (at most 10000), then answers `ETIMEDOUT`; with 0 it
answers `EAGAIN` at once.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `name` | `String` | string |
| `priority` | `U32` | int |
| `data` | `Bytes` | blob |
| `wait_ms` | `U32` | int |

Returns `()`.

```rhai
let result = sys::mqueue::send(name, priority, data, wait_ms);
```

### `receive(name, wait_ms)`

`Receive(name: String, wait_ms: U32) -> (priority: U32, data: Bytes)`

Take the oldest message of the highest priority. While there is none the
call waits `wait_ms` (at most 10000), then answers `ETIMEDOUT`; with 0 it
answers `EAGAIN` at once.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `name` | `String` | string |
| `wait_ms` | `U32` | int |

Returns a map:

| Name | IDL type | Script value |
|---|---|---|
| `priority` | `U32` | int |
| `data` | `Bytes` | blob |

```rhai
let result = sys::mqueue::receive(name, wait_ms);
```

### `remove(name)`

`Remove(name: String) -> ()`

Take the name away. Programs that have the queue open keep it until they
let go.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `name` | `String` | string |

Returns `()`.

```rhai
let result = sys::mqueue::remove(name);
```

## Types

### `QueueInfo`

What a queue is, and how full.

| Name | IDL type | Script value |
|---|---|---|
| `capacity` | `U32` | int |
| `message_size` | `U32` | int |
| `waiting` | `U32` | int |
| `mode` | `U32` | int |
| `uid` | `U32` | int |
| `gid` | `U32` | int |

```rhai
let value = sys::mqueue::new_queue_info();
```

## See also

- [Messenger APIs for Rhai](index.md)
- [msg: Messenger from Rhai](../msg.md)
- [os.lazy.mqueue.v1 on the wire](../../idl/os.lazy.mqueue.v1.md)
