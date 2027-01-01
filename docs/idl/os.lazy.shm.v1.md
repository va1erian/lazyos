# `os.lazy.shm.v1`

Interface id: `0xc8c511146324bc20`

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

## Methods

| Method | Id | Kind | Signature |
|---|---|---|---|
| Create | 420340861 | sync | `(name: String, mode: U32) -> ()` |
| List | 220805025 | sync | `(after: String) -> (names: Array<String>)` |
| Stat | 1399291575 | sync | `(name: String) -> (info: ObjectInfo)` |
| Resize | 395326401 | sync | `(name: String, size: U64) -> ()` |
| Read | 1326182373 | sync | `(name: String, offset: U64, length: U32) -> (data: Bytes)` |
| Write | 1717336572 | sync | `(name: String, offset: U64, data: Bytes) -> (written: U32)` |
| SetMode | 151600524 | sync | `(name: String, mode: U32) -> ()` |
| Remove | 564498461 | sync | `(name: String) -> ()` |

## Service

- Served under the registry name `os.lazy.shm`; registered once.

## Scopes, deadlines and retries

| Method | Scope interface | Scope id | Deadline | Retry |
|---|---|---|---|---|
| Create | this interface | - | 10000 ms | never |
| List | this interface | - | 10000 ms | safe |
| Stat | this interface | - | 10000 ms | safe |
| Resize | this interface | - | 10000 ms | never |
| Read | this interface | - | 10000 ms | safe |
| Write | this interface | - | 10000 ms | never |
| SetMode | this interface | - | 10000 ms | never |
| Remove | this interface | - | 10000 ms | never |

## struct `ObjectInfo`

- `size: U64`
- `mode: U32`
- `uid: U32`
- `gid: U32`
