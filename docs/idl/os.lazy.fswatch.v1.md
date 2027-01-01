# `os.lazy.fswatch.v1`

Interface id: `0xb2dbafc5fc55b9c`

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

## Methods

| Method | Id | Kind | Signature |
|---|---|---|---|
| Open | 1401622761 | sync | `() -> (fd: U32)` |
| Add | 499362324 | sync | `(fd: U32, path: String, events: U32, follow: Bool) -> (watch: U32)` |
| Remove | 564498461 | sync | `(fd: U32, watch: U32) -> ()` |
| Read | 1326182373 | sync | `(fd: U32, wait_ms: U32) -> (changes: Array<Change>)` |
| Close | 1300671683 | sync | `(fd: U32) -> ()` |

## Service

- Served under the registry name `os.lazy.fswatch`; registered once.

## Scopes, deadlines and retries

| Method | Scope interface | Scope id | Deadline | Retry |
|---|---|---|---|---|
| Open | this interface | - | 20000 ms | never |
| Add | this interface | - | 20000 ms | never |
| Remove | this interface | - | 20000 ms | never |
| Read | this interface | - | 20000 ms | never |
| Close | this interface | - | 20000 ms | never |

## struct `Change`

- `watch: U32`
- `events: U32`
- `cookie: U32`
- `name: String`
