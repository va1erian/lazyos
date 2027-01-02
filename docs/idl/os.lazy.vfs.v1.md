# `os.lazy.vfs.v1`

Interface id: `0x13d8f946bc2d9a45`

Files by path, for what the native file calls do not cover
(`docs/architecture/kernel-services.md`). The kernel itself serves this
interface: it answers a call at once, as the task that made it, with that
task's user, groups and label. No service stands in between, so none can be
talked into using its own rights, and a call here may do exactly what the
same Linux call may do from the same task. A handle to the service is
therefore worth nothing by itself: whoever uses it acts as themselves.

Every path is absolute and at most 4095 bytes, with no NUL. A symbolic link
in a directory leading to the last name is followed, under the rules of
`docs/architecture/symlinks.md`; what happens to a link in the last place is
said by each method. Names that are in no filesystem (`/proc`, `/dev` and
the program aliases in `/bin`) are not found here.

Refusals are the standard error field with a Linux errno: `ENOENT`,
`EACCES`, `EPERM`, `ELOOP` (over 40 links), `ENAMETOOLONG`, `EINVAL` for a
path that is not absolute, `EAGAIN` for a disk driver that calls while a
filesystem waits for a disk.

## Methods

| Method | Id | Kind | Signature |
|---|---|---|---|
| Symlink | 453641460 | sync | `(target: String, path: String) -> ()` |
| ReadLink | 938309737 | sync | `(path: String) -> (target: String)` |
| Stat | 1399291575 | sync | `(path: String, follow: Bool) -> (info: NodeInfo)` |
| RealPath | 670631710 | sync | `(path: String) -> (real: String)` |
| SetOwner | 1182499510 | sync | `(path: String, uid: Option<U32>, gid: Option<U32>) -> ()` |
| MakeFifo | 1927905725 | sync | `(path: String, mode: U32) -> ()` |
| OpenFifo | 215489299 | sync | `(path: String, access: FifoAccess) -> (fd: U32)` |
| ReadFifo | 1055862551 | sync | `(fd: U32, max: U32) -> (data: Bytes)` |
| WriteFifo | 351853666 | sync | `(fd: U32, data: Bytes) -> ()` |
| CloseFifo | 306294713 | sync | `(fd: U32) -> ()` |
| CopyRange | 660551401 | sync | `(source: String, source_at: U64, target: String, target_at: U64, length: U64) -> (copied: U64)` |
| GetAttribute | 1900852173 | sync | `(path: String, name: String, follow: Bool, offset: U32) -> (value: Bytes, length: U32)` |
| ListAttributes | 655106488 | sync | `(path: String, follow: Bool, after: String) -> (names: Array<String>)` |
| SetAttribute | 327499049 | sync | `(path: String, name: String, value: Bytes, mode: AttributeMode, follow: Bool) -> ()` |
| RemoveAttribute | 263411143 | sync | `(path: String, name: String, follow: Bool) -> ()` |

## Service

- Served under the registry name `os.lazy.vfs`; registered once.

## Scopes, deadlines and retries

| Method | Scope interface | Scope id | Deadline | Retry |
|---|---|---|---|---|
| Symlink | this interface | - | 30000 ms | never |
| ReadLink | this interface | - | 30000 ms | safe |
| Stat | this interface | - | 30000 ms | safe |
| RealPath | this interface | - | 30000 ms | safe |
| SetOwner | this interface | - | 30000 ms | never |
| MakeFifo | this interface | - | 30000 ms | never |
| OpenFifo | this interface | - | 30000 ms | never |
| ReadFifo | this interface | - | 30000 ms | never |
| WriteFifo | this interface | - | 30000 ms | never |
| CloseFifo | this interface | - | 30000 ms | never |
| CopyRange | this interface | - | 30000 ms | never |
| GetAttribute | this interface | - | 30000 ms | safe |
| ListAttributes | this interface | - | 30000 ms | safe |
| SetAttribute | this interface | - | 30000 ms | never |
| RemoveAttribute | this interface | - | 30000 ms | never |

## struct `NodeInfo`

- `kind: U32`
- `size: U64`
- `mode: U32`
- `uid: U32`
- `gid: U32`
- `links: U32`
- `modified_unix: U64`
- `ino: U64`

## enum `NodeKind`

- File, Directory, Symlink, Fifo

## enum `FifoAccess`

- Read, Write, Both

## enum `AttributeMode`

- Any, Create, Replace
