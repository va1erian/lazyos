# `sys::fswatch`

The Rhai module for the Messenger interface `os.lazy.fswatch.v1`. Wire-level reference: [os.lazy.fswatch.v1](../../idl/os.lazy.fswatch.v1.md).

Being told of changes to files (`docs/architecture/file-watches.md`): what
`inotify` does for Linux programs, and with the same descriptors.

The kernel itself serves this interface
(`docs/architecture/kernel-services.md`): it answers as the calling task. A
watch needs the right to read the file, when it is set. The descriptor is in
the caller's own table, so nobody else can use it.

What happened is a sum of these numbers, which are Linux's `IN_*`. On a
watched file, or an entry of a watched directory: 0x1 read, 0x2 contents
changed, 0x4 attributes or links changed, 0x8 closed after being open for
writing, 0x10 closed otherwise, 0x20 opened. On an entry of a watched
directory: 0x40 moved away, 0x80 moved here, 0x100 made, 0x200 removed. On
the watched file itself: 0x400 removed, 0x800 moved. Told without being asked
for: 0x2000 its file system was unmounted, 0x4000 events were lost, 0x8000
the watch ended. 0x40000000 is added when it is about a directory.

Native programs open no file in the kernel, so of what they do only changes
are told, not 0x1, 0x8, 0x10 and 0x20. To see a file saved by any program,
ask for 0x2 and 0x80 as well as 0x8.

Refusals are the standard error field with a Linux errno: `ENOENT`,
`EACCES`, `ENOTDIR`, `ELOOP`, `EBADF` for a descriptor that is none of these,
`EINVAL`, `EMFILE` with 32 watchers, `ENOSPC` with 8192 watches or 1 MiB of
their paths, `EAGAIN` and `ETIMEDOUT` as said below, `EINTR` when a signal
ends a wait. `Add` answers `EAGAIN` to a disk driver that calls while a
filesystem waits for a disk.

## Functions

### `open()`

`Open() -> (fd: U32)`

A new watcher with no watches. The descriptor is ready to read, for
whatever waits on descriptors, when something happened.

Returns `fd`: `U32` (int).

```rhai
let result = sys::fswatch::open();
```

### `add(fd, path, events, follow)`

`Add(fd: U32, path: String, events: U32, follow: Bool) -> (watch: U32)`

Watch the file or directory at the absolute `path` for `events`, of 0xfff.
Adding one that is watched already replaces what it is watched for. A
symbolic link in the last place is followed if `follow` says so.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `fd` | `U32` | int |
| `path` | `String` | string |
| `events` | `U32` | int |
| `follow` | `Bool` | bool |

Returns `watch`: `U32` (int).

```rhai
let result = sys::fswatch::add(fd, path, events, follow);
```

### `remove(fd, watch)`

`Remove(fd: U32, watch: U32) -> ()`

End a watch.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `fd` | `U32` | int |
| `watch` | `U32` | int |

Returns `()`.

```rhai
let result = sys::fswatch::remove(fd, watch);
```

### `read(fd, wait_ms)`

`Read(fd: U32, wait_ms: U32) -> (changes: Array<Change>)`

Take the oldest changes, as many as an answer holds. While there is none
the call waits `wait_ms` (at most 10000), then answers `ETIMEDOUT`; with 0
it answers `EAGAIN` at once.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `fd` | `U32` | int |
| `wait_ms` | `U32` | int |

Returns `changes`: `Array<Change>` (array of map (`Change`)).

```rhai
let result = sys::fswatch::read(fd, wait_ms);
```

### `close(fd)`

`Close(fd: U32) -> ()`

Close the watcher, and with it its watches.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `fd` | `U32` | int |

Returns `()`.

```rhai
let result = sys::fswatch::close(fd);
```

## Types

### `Change`

One thing that happened.

| Name | IDL type | Script value |
|---|---|---|
| `watch` | `U32` | int |
| `events` | `U32` | int |
| `cookie` | `U32` | int |
| `name` | `String` | string |

```rhai
let value = sys::fswatch::new_change();
```

## See also

- [Messenger APIs for Rhai](index.md)
- [msg: Messenger from Rhai](../msg.md)
- [os.lazy.fswatch.v1 on the wire](../../idl/os.lazy.fswatch.v1.md)
