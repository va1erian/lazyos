# Extended attributes

An extended attribute is a small value with a name, kept with a file beside its
owner and its permission bits. Linux programs use them through twelve calls
(`getxattr`, `setxattr`, `listxattr`, `removexattr`, and the `l` and `f` form of
each), and a program that speaks Messenger has the same things in
`os.lazy.vfs.v1` (`GetAttribute`, `SetAttribute`, `ListAttributes`,
`RemoveAttribute`). Both go through the same functions.

**Key files**

| Path | Role |
|---|---|
| `kernel/src/fs/vfs/xattr.rs` | The rules: who may read, change and list which name |
| `kernel/src/fs/abi_xattr.rs` | The entry points of the Linux calls and the service; tells watchers of a change |
| `kernel/src/process/linux/xattr.rs` | The twelve calls: arguments, errno, and what is no file of any filesystem |
| `kernel/src/ipc/kernel_services/vfs/xattr.rs` | The Messenger methods |
| `libs/ext2fs/src/xattr.rs`, `xattr/block.rs` | ext2: changing attributes, and the block that holds them |
| `kernel/src/fs/ramfs/xattr.rs` | The ramfs: kept with the node, charged to its owner |
| `kernel/src/tests/ext2_suite/data_fds/xattrs/`, `libs/ext2fs/src/tests/{xattr,xattr_crash}.rs` | The tests |

## Who may do what

The first part of the name decides. The rules are Linux's:

| Name | Read | Change |
|---|---|---|
| `user.*`, on a file or a directory | whoever may read it | whoever may write it; a sticky directory's (`/tmp`) only its owner and root |
| `user.*`, on a link or a FIFO | `ENODATA` | `EPERM`, for root too: their bits do not say who may store data there |
| `trusted.*` | root; `ENODATA` for everybody else, and `listxattr` leaves them out | root |
| `security.*` | whoever reaches the file | root |
| anything else, `system.posix_acl_access` too | `EOPNOTSUPP` | `EOPNOTSUPP` |

* **No attribute gives anybody a right.** Nothing in LazyOS reads one to decide
  something. `security.capability` is stored like any other value and `execve`
  does not look at it: a program's rights come from its user and its package's
  label ([security-model.md](../security-model.md)).
* **Access lists are refused, not stored.** A `system.posix_acl_access` that is
  kept and not enforced would promise a protection that is not there.
* **Listing names needs no right to the file**, only search permission on the
  way to it, like the rest of its metadata.
* **A confined label** ([process-sandbox.md](process-sandbox.md)) needs a read
  grant for the file to read or list and a write grant to change, whatever the
  name, by path or by descriptor. Without one it is `EPERM`, whether the file is
  there or not.
* A call by descriptor does not search the path again. What the file's own bits
  allow is asked at the call, as on Linux, and not taken from how it was opened.

A file unlinked while open still has its attributes; one renamed over another
brings its own. What no filesystem holds (`/proc`, `/dev`, a pipe) has none and
takes none. A copy (`copy_file_range`) does not take them along.

## ext2

The format is Linux's, so a volume moves between the two: one block for all the
attributes of a file, named by the inode (`i_file_acl`), with the entries from
its start and the values from its end. `e2fsck` and `debugfs` read it.

* **One block is the limit.** A set that does not fit is `ENOSPC` and changes
  nothing. On a volume with 1 KiB blocks that is about 1000 bytes for all of a
  file's attributes.
* **A change writes a new block.** The inode then points to it and the old one
  is freed, so a power cut leaves the old set or the new one, whole. Only on a
  full volume is the block written in place, so that attributes can be removed
  there.
* **A block may have several owners.** Linux shares one between files with the
  same attributes. A change copies it, and the last owner frees it. LazyOS itself
  never makes a shared one.
* **The volume says that it has them** (the `ext_attr` feature bit), set on an
  older volume before its first attribute.
* **Attributes inside an inode** (ext4 with 256-byte inodes) are not read or
  written. A file that has some is `EOPNOTSUPP`, so that no answer leaves half of
  them out.
* Every block read is checked: an entry or a value that leads out of it is
  `EIO`. The crash repair claims the blocks of the files it keeps, and refuses a
  volume with a shared or damaged one, as it does for other damage that no crash
  leaves ([filesystem.md](filesystem.md)).

## The ramfs

Attributes count as bytes of the file's owner: the name, the value and 64 bytes
each. They are bound by the caps of the filesystem and of each owner, move with
`chown`, and are 69632 bytes at most for one file, which has room for the longest
value Linux takes (65536).

The other filesystems (FAT, the copy-up root, a user-space one) keep none: lists
are empty and a change is `EOPNOTSUPP`.

## Through Messenger

An answer is 20 KiB at most ([kernel-services.md](kernel-services.md)), so
`GetAttribute` gives up to 16 KiB of a value from an offset, with the whole
length, and `ListAttributes` the first names after a given one. Every value on
ext2 comes in one answer.
