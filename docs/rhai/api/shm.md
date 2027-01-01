# `sys::shm`

The Rhai module for the Messenger interface `os.lazy.shm.v1`. Wire-level reference: [os.lazy.shm.v1](../../idl/os.lazy.shm.v1.md).

POSIX shared memory by name (`docs/architecture/shared-memory.md`). The
objects are the ones `shm_open` makes: the files of `/dev/shm`. What is
written here is seen at once by every Linux program that has the object
mapped, and what such a program stores is read here.

The kernel itself serves this interface
(`docs/architecture/kernel-services.md`): it answers as the calling task,
and a call may do exactly what the same file call may do from that task.
The mode of an object says who may read and write it, and only its owner
removes it.

A name is 1 to 255 bytes with no `/` and no NUL, is not `.` or `..`, and
does not start with `.unlinked-`, which is the kernel's: what `shm_open` is
given, without the leading slash. Objects live in memory
until they are removed or the system stops, and their bytes count towards
their owner's share.

Two native programs that want memory in common and can send each other a
message need none of this: a `Buffer` is mapped by both and has no name to
guess.

Refusals are the standard error field with a Linux errno: `EINVAL` for a bad
name, mode or length, `ENAMETOOLONG`, `ENOENT`, `EEXIST`, `EACCES`, `EPERM`, `ENOSPC` when the
owner or the system holds too much.

## Functions

### `create(name, mode)`

`Create(name: String, mode: U32) -> ()`

Make the empty object `name`, owned by the caller. `mode` is its
permission bits (`0o777` at most), less the umask, which
Linux programs set and which is one for the whole system (`0o022` from
boot on); `SetMode` takes the bits as they are. `EEXIST` when there is
one.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `name` | `String` | string |
| `mode` | `U32` | int |

Returns `()`.

```rhai
let result = sys::shm::create(name, mode);
```

### `list(after)`

`List(after: String) -> (names: Array<String>)`

The first names after `after` in byte order; an empty `after` starts from
the first of all. One answer holds 16 KiB of names, so ask again with the
last one it has until an answer is empty.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `after` | `String` | string |

Returns `names`: `Array<String>` (array of string).

```rhai
let result = sys::shm::list(after);
```

### `stat(name)`

`Stat(name: String) -> (info: ObjectInfo)`

What the object is.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `name` | `String` | string |

Returns `info`: `ObjectInfo` (map (`ObjectInfo`)).

```rhai
let result = sys::shm::stat(name);
```

### `resize(name, size)`

`Resize(name: String, size: U64) -> ()`

Set the size. New bytes read as zero.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `name` | `String` | string |
| `size` | `U64` | int |

Returns `()`.

```rhai
let result = sys::shm::resize(name, size);
```

### `read(name, offset, length)`

`Read(name: String, offset: U64, length: U32) -> (data: Bytes)`

Up to `length` bytes (at most 16384) from `offset`; fewer at the end.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `name` | `String` | string |
| `offset` | `U64` | int |
| `length` | `U32` | int |

Returns `data`: `Bytes` (blob).

```rhai
let result = sys::shm::read(name, offset, length);
```

### `write(name, offset, data)`

`Write(name: String, offset: U64, data: Bytes) -> (written: U32)`

Put `data` (at most 16384 bytes) at `offset`, growing the object when it
ends past the size. The answer is how many bytes fitted.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `name` | `String` | string |
| `offset` | `U64` | int |
| `data` | `Bytes` | blob |

Returns `written`: `U32` (int).

```rhai
let result = sys::shm::write(name, offset, data);
```

### `set_mode(name, mode)`

`SetMode(name: String, mode: U32) -> ()`

Change the permission bits; the owner's to do.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `name` | `String` | string |
| `mode` | `U32` | int |

Returns `()`.

```rhai
let result = sys::shm::set_mode(name, mode);
```

### `remove(name)`

`Remove(name: String) -> ()`

Take the name away. Programs that have the object open or mapped keep
it until they let go.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `name` | `String` | string |

Returns `()`.

```rhai
let result = sys::shm::remove(name);
```

## Types

### `ObjectInfo`

What an object is.

| Name | IDL type | Script value |
|---|---|---|
| `size` | `U64` | int |
| `mode` | `U32` | int |
| `uid` | `U32` | int |
| `gid` | `U32` | int |

```rhai
let value = sys::shm::new_object_info();
```

## See also

- [Messenger APIs for Rhai](index.md)
- [msg: Messenger from Rhai](../msg.md)
- [os.lazy.shm.v1 on the wire](../../idl/os.lazy.shm.v1.md)
