# `sys::vfs`

The Rhai module for the Messenger interface `os.lazy.vfs.v1`. Wire-level reference: [os.lazy.vfs.v1](../../idl/os.lazy.vfs.v1.md).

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

## Functions

### `symlink(target, path)`

`Symlink(target: String, path: String) -> ()`

Make a symbolic link at `path` holding `target`, which is stored as
given (1 to 4095 bytes) and need not name anything. `EEXIST` for a name
in use; `EPERM` on a filesystem without links and for a task with a
confined label.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `target` | `String` | string |
| `path` | `String` | string |

Returns `()`.

```rhai
let result = sys::vfs::symlink(target, path);
```

### `read_link(path)`

`ReadLink(path: String) -> (target: String)`

The target of the symbolic link at `path`, as stored. `EINVAL` for a
name that is not a link.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `path` | `String` | string |

Returns `target`: `String` (string).

```rhai
let result = sys::vfs::read_link(path);
```

### `stat(path, follow)`

`Stat(path: String, follow: Bool) -> (info: NodeInfo)`

What `path` is. A link in the last place is reported itself, unless
`follow` asks for what it leads to.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `path` | `String` | string |
| `follow` | `Bool` | bool |

Returns `info`: `NodeInfo` (map (`NodeInfo`)).

```rhai
let result = sys::vfs::stat(path, follow);
```

### `real_path(path)`

`RealPath(path: String) -> (real: String)`

The path `path` leads to, with every link followed: the name to give a
native file call, which follows none. `ENOENT` when nothing is there.
Somebody may change a link afterwards; a native call then fails with
`ELOOP` instead of going elsewhere. Native file calls take at most 1024
bytes of path, so a longer answer is of no use to them.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `path` | `String` | string |

Returns `real`: `String` (string).

```rhai
let result = sys::vfs::real_path(path);
```

### `set_owner(path, uid, gid)`

`SetOwner(path: String, uid: Option<U32>, gid: Option<U32>) -> ()`

Change the owner and the group of `path`, of a link itself. An absent
one is left alone. The rules are `lchown`'s: only root changes an
owner, and an owner gives a file only to its own group.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `path` | `String` | string |
| `uid` | `Option<U32>` | int or () |
| `gid` | `Option<U32>` | int or () |

Returns `()`.

```rhai
let result = sys::vfs::set_owner(path, uid, gid);
```

### `make_fifo(path, mode)`

`MakeFifo(path: String, mode: U32) -> ()`

Make a FIFO (a named pipe, `docs/architecture/fifos.md`) at `path` with
permission bits `mode` less the system's umask. `EEXIST` for a name in
use; `EPERM` on a filesystem that holds none.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `path` | `String` | string |
| `mode` | `U32` | int |

Returns `()`.

```rhai
let result = sys::vfs::make_fifo(path, mode);
```

### `open_fifo(path, access)`

`OpenFifo(path: String, access: FifoAccess) -> (fd: U32)`

Open the FIFO at `path`, following a link, for a `FifoAccess`. The
answer is a descriptor in the caller's own table, which a wait set
watches (`READABLE`, `WRITABLE`); it is not inherited by a program the
caller starts. Nothing here ever waits: opening for `Write` while
nobody has the FIFO open for reading is `ENXIO` (open for `Both` to be
there first), and `EINVAL` says `path` is no FIFO.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `path` | `String` | string |
| `access` | `FifoAccess` | string (`FifoAccess` variant) |

Returns `fd`: `U32` (int).

```rhai
let result = sys::vfs::open_fifo(path, access);
```

### `read_fifo(fd, max)`

`ReadFifo(fd: U32, max: U32) -> (data: Bytes)`

Take up to `max` bytes (4096 at most) out of a FIFO in the caller's
descriptor table.
Empty data means that nobody has it open for writing; `EAGAIN` that
nothing is there yet.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `fd` | `U32` | int |
| `max` | `U32` | int |

Returns `data`: `Bytes` (blob).

```rhai
let result = sys::vfs::read_fifo(fd, max);
```

### `write_fifo(fd, data)`

`WriteFifo(fd: U32, data: Bytes) -> ()`

Put `data` (4096 bytes at most, `EMSGSIZE` above that) into a FIFO in
the caller's descriptor table: all of it, never mixed with another writer's, or nothing.
`EAGAIN` while there is no room, `EPIPE` when nobody can read it.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `fd` | `U32` | int |
| `data` | `Bytes` | blob |

Returns `()`.

```rhai
let result = sys::vfs::write_fifo(fd, data);
```

### `close_fifo(fd)`

`CloseFifo(fd: U32) -> ()`

Close a FIFO in the caller's descriptor table, however it was opened.
`EBADF` for a descriptor of any other kind.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `fd` | `U32` | int |

Returns `()`.

```rhai
let result = sys::vfs::close_fifo(fd);
```

### `copy_range(source, source_at, target, target_at, length)`

`CopyRange(source: String, source_at: U64, target: String, target_at: U64, length: U64) -> (copied: U64)`

Copy `length` bytes at `source_at` of the file `source` to `target_at` of
the file `target`, which must be there and may be longer: to copy a
whole file, make an empty one first. Links are followed. The answer is
how many bytes went, which may be fewer than asked for: where `source`
ends, after about 2 GiB, and where something failed on the way (a full
disk), which the next call tells. Ask again for the rest until it is 0. The
caller needs read permission to the one and write permission to the
other. `EISDIR` and `EINVAL` for what is no file, `EINVAL` also for a
range that overlaps its own copy, or that may (two names with a `~` on a
FAT volume), `EOVERFLOW` and `EFBIG` for one that
goes past the largest offset.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `source` | `String` | string |
| `source_at` | `U64` | int |
| `target` | `String` | string |
| `target_at` | `U64` | int |
| `length` | `U64` | int |

Returns `copied`: `U64` (int).

```rhai
let result = sys::vfs::copy_range(source, source_at, target, target_at, length);
```

### `get_attribute(path, name, follow, offset)`

`GetAttribute(path: String, name: String, follow: Bool, offset: U32) -> (value: Bytes, length: U32)`

The value of the extended attribute `name` of `path`
(`docs/architecture/xattrs.md`), of a link in the last place itself
unless `follow` is set. `ENODATA` when it has none of that name or the
caller may not know; `ENOTSUP` for a name that does not begin with
`user.`, `trusted.` or `security.`, and on a filesystem without
attributes. A `user.` one needs read permission to the file. `length` is
the whole value's; `value` is its bytes from `offset`, 16 KiB at most.
A longer one (ext2 holds none) is read in parts, and somebody may change
it between two of them.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `path` | `String` | string |
| `name` | `String` | string |
| `follow` | `Bool` | bool |
| `offset` | `U32` | int |

Returns a map:

| Name | IDL type | Script value |
|---|---|---|
| `value` | `Bytes` | blob |
| `length` | `U32` | int |

```rhai
let result = sys::vfs::get_attribute(path, name, follow, offset);
```

### `list_attributes(path, follow, after)`

`ListAttributes(path: String, follow: Bool, after: String) -> (names: Array<String>)`

The first names after `after`, in byte order, of the extended
attributes of `path`; an empty `after` starts from the first of all. One
answer holds 16 KiB of names, so ask again with the last one it has until
an answer is empty. Those of `trusted.` are left out for everybody but
root.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `path` | `String` | string |
| `follow` | `Bool` | bool |
| `after` | `String` | string |

Returns `names`: `Array<String>` (array of string).

```rhai
let result = sys::vfs::list_attributes(path, follow, after);
```

### `set_attribute(path, name, value, mode, follow)`

`SetAttribute(path: String, name: String, value: Bytes, mode: AttributeMode, follow: Bool) -> ()`

Give `path` the extended attribute `name` with `value` (64 KiB at most,
`E2BIG` above that), as the `AttributeMode` says. `EPERM` for a `user.`
one of anything but a file or a directory, which also needs write
permission, and for any other one from everybody but root. `ENOSPC` when
the attributes of a file would outgrow what its filesystem keeps: on
ext2, a block for all of them together.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `path` | `String` | string |
| `name` | `String` | string |
| `value` | `Bytes` | blob |
| `mode` | `AttributeMode` | string (`AttributeMode` variant) |
| `follow` | `Bool` | bool |

Returns `()`.

```rhai
let result = sys::vfs::set_attribute(path, name, value, mode, follow);
```

### `remove_attribute(path, name, follow)`

`RemoveAttribute(path: String, name: String, follow: Bool) -> ()`

Take the extended attribute `name` from `path`. The rules are
`SetAttribute`'s; `ENODATA` when it has none of that name.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `path` | `String` | string |
| `name` | `String` | string |
| `follow` | `Bool` | bool |

Returns `()`.

```rhai
let result = sys::vfs::remove_attribute(path, name, follow);
```

## Types

### `NodeInfo`

What a name refers to.

| Name | IDL type | Script value |
|---|---|---|
| `kind` | `U32` | int |
| `size` | `U64` | int |
| `mode` | `U32` | int |
| `uid` | `U32` | int |
| `gid` | `U32` | int |
| `links` | `U32` | int |
| `modified_unix` | `U64` | int |
| `ino` | `U64` | int |

```rhai
let value = sys::vfs::new_node_info();
```

### `NodeKind`

A string; the constants of this module are:

- `NODE_KIND_FILE` = `"File"`
- `NODE_KIND_DIRECTORY` = `"Directory"`
- `NODE_KIND_SYMLINK` = `"Symlink"`
- `NODE_KIND_FIFO` = `"Fifo"`

`NODE_KIND` is the array of all of them.

### `FifoAccess`

A string; the constants of this module are:

- `FIFO_ACCESS_READ` = `"Read"`
- `FIFO_ACCESS_WRITE` = `"Write"`
- `FIFO_ACCESS_BOTH` = `"Both"`

`FIFO_ACCESS` is the array of all of them.

### `AttributeMode`

A string; the constants of this module are:

- `ATTRIBUTE_MODE_ANY` = `"Any"`
- `ATTRIBUTE_MODE_CREATE` = `"Create"`
- `ATTRIBUTE_MODE_REPLACE` = `"Replace"`

`ATTRIBUTE_MODE` is the array of all of them.

## See also

- [Messenger APIs for Rhai](index.md)
- [msg: Messenger from Rhai](../msg.md)
- [os.lazy.vfs.v1 on the wire](../../idl/os.lazy.vfs.v1.md)
