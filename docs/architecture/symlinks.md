# Symbolic links

A symbolic link is a name that holds a path. This page says what that means
on LazyOS, first for security and then for the code. The Linux ABI has the
calls programs expect (`symlink`, `readlink`, `lstat`, `lchown`,
`O_NOFOLLOW`, ...), and a program that speaks Messenger has the same things in
`os.lazy.vfs.v1`; the rules below say who follows a link, when, and who
never does.

## The danger

A link lets one user choose which file another program's path means. The
classic attack: a privileged program opens a path in a directory an attacker
can write, and the attacker puts a link there just before the open. Checking
first does not help, because the link can be swapped in after the check.

LazyOS adds two things that care about paths and not only about files: a
confined label is judged by the path it names (`ipc/confine.rs`,
`libs/filepolicy`), and packages, system files and homes are told apart by
where they live. Neither may be fooled by a second path to the same file.

## The rules

1. **The VFS never follows a link.** Every `Vfs` operation takes a path and
   acts on exactly that path. A link met on the way is `ELOOP`. A link at the
   end is the node itself for the calls that act on names and metadata
   (`stat`, `unlink`, `rename`, `link`, `chown`, times), and `ELOOP` for the
   calls that need a file or a directory (`open`, `read`, `write`,
   `truncate`, `readdir`, any permission check of the link's own bits).
2. **One place follows links:** the resolver in front of the Linux calls
   (`Vfs::follow`, reached only through `cwd::resolve_at`) and of
   `os.lazy.vfs.v1` (rule 12). It turns a path
   into one with no links in it, and the VFS operation then walks *that* path
   again with every check it always made.
3. **A race fails, it does not redirect.** Between the resolver and the
   operation someone may swap a component for a link. The operation meets a
   link it does not follow and answers `ELOOP`.
4. **Permission bits and label rules are judged on both ends.** Following a
   link needs search permission on the directories leading to the link and, for
   a confined label, a rule that lets it read the link. A name that a later
   `..` takes away again gives one answer whether it is a link or not, so a
   path cannot be used to ask what a private directory holds: `EACCES` where
   the caller may not search, and for a name out of a label's sight the path
   as it folds. The target is then
   judged by the operation, under its own path. So a link gives no access its
   reader did not have: a sandboxed app that is allowed `/home/a/Downloads`
   and finds a link there to `/home/a/.ssh/id` is refused, because
   `/home/a/.ssh/id` is what its rules are asked about.
5. **A confined label cannot make a link** (`EPERM`). It could gain nothing
   itself, but a user's unconfined programs would follow a link left in the
   one directory the sandbox may write. For the same reason it cannot rename
   or hard link one that is there; it may remove it. It can still move a
   directory of its own with the user's relative link inside, which then leads
   somewhere else: the last part of rule 6 holds here too.
6. **Whose links are followed.** Two rules, both `EACCES` when refused:
   * In a sticky, world-writable directory (`/tmp`), a link is followed only
     when the follower owns it or the directory's owner does. This is Linux's
     `fs.protected_symlinks`, always on.
   * A system identity (uid 0 and every service uid below the first human
     one, 1000) follows only links that root or itself owns, everywhere. This
     is stricter than Linux. It is what keeps a root helper that works in a
     user's home (`init` archiving or removing one) from being steered out of
     it by a link swapped in half way.
   * So that nobody borrows a trusted link, only its owner or root may rename
     or hard link one (`EPERM`), even where the directory's permissions would
     allow it. Linux restricts only the hard link. A *directory* with somebody
     else's link in it can still be moved by whoever may rename the directory:
     a relative link that leads up out of it then leads elsewhere. Root should
     leave absolute links in directories others can write.
7. **Native calls never follow.** The services written for LazyOS (`pkgd`,
   `confd`, `accountsd`, `logd`, ...) use the native file calls, which go
   straight to the VFS, so rule 1 is all they get. `stat` reports a link as
   its own kind and `readdir` tags it `l`, so a service that walks a tree
   sees the link and can remove it, and cannot walk through it.
8. **WASI never follows** either: a WASI path must stay under the directory
   it was opened from, and a link could leave it.
9. **Packages hold no links.** `libs/pkgstore` refuses an archive entry that
   is not a file or a directory, as before.
10. **A directory a process already holds is not looked up through links
    again.** The working directory and a directory descriptor are kept as
    link-free paths. If somebody replaces one of their components with a link
    later, relative paths fail with `ELOOP`.
11. **A helper keeps its label.** A program a package binds to a child label
    (`ipc::children`) takes that label for any name it was called by on the way
    to its file, the first one first, so neither a link put at the bound path
    nor one that leads there loses it the label. One that leads to a
    native program is refused: that would run with the app's label.
12. **Messenger gives no second set of rights.** `os.lazy.vfs.v1` makes, reads
    and resolves links with the same resolver and the same VFS operations as
    the Linux calls, in the task that calls: its user, its groups, its label.
    No service does it on anybody's behalf ([kernel-services.md](kernel-services.md)).
    A native program that wants to go through a link asks for `RealPath` and
    gives the answer to a native call, which rule 1 then judges.

A hard link to somebody else's symbolic link is refused (`EPERM`): only the
owner or root may make one, or rule 6 could be met with a borrowed link.

## Which mounts have links

ext2 volumes and the ramfs (`/tmp`, `/transient`). FAT, the copy-up root
overlay and user-space filesystems answer `EPERM` to `symlink`, and a
directory entry of another kind from a FUSE daemon is refused as it was. A
network share therefore cannot hand the machine a link.

The kernel's own `/proc/self/exe`, `/proc/self/cwd` and `/proc/self/fd/<n>`
are not links in a filesystem. They answer `readlink` as before.

## How a path is resolved

`Vfs::follow(id, base, raw, last)` walks `raw` from the link-free directory
`base`:

* `.` and empty components drop, `..` removes the last resolved component. A
  `..` after a link therefore leaves the *target's* directory, as POSIX says.
* A component that is a link is replaced by its target (an absolute target
  starts again at `/`). The 41st link is `ELOOP`; a path of `PATH_MAX` bytes
  or more is `ENAMETOOLONG`. A call looks up at most 4,096 components,
  whatever the links add (`ELOOP` beyond), and lets other tasks run every 64.
* A component that does not exist is kept as it is, and the operation reports
  it. Names the kernel makes up (`/bin/ls`, `/etc/passwd`, `/proc/...`) are
  such components, so a link may point at them.
* The owner, the kind and the target of a link are read from the filesystem
  in one hold of its names lock, so they are always of the same link.

`last` says what the final component means:

| `last` | A final link | Used by |
| --- | --- | --- |
| `Follow` | followed | `open`, `stat`, `access`, `chmod`, `chown`, `chdir`, `execve`, `truncate`, `statfs`, `linkat` with `AT_SYMLINK_FOLLOW` |
| `Keep` | kept, unless the path ends in `/` | `lstat`, `lchown`, `readlink`, `AT_SYMLINK_NOFOLLOW`, `O_NOFOLLOW`, `linkat` |
| `Entry` | kept, whatever the path ends in | `unlink`, `rmdir`, `rename` |
| `New` | kept | `mkdir`, `symlink`, the new name of `link`, `open` with `O_CREAT` and `O_EXCL` |

Except with `New`, a path that ends in `/` and names something that is not a
directory is `ENOTDIR`, and so is a link in the last place whose target ends
that way. One that names nothing yet is made without the slash, as before.

`open(O_CREAT)` through a link whose target does not exist creates the target,
as on Linux, under the same follow rules.

A path the dentry cache already knows, with no `..` in it, has no link before
its last component, because only a link-free walk puts a name in the cache.
Such a path costs one look at the cache.

## On disk

ext2 links are the standard ones, so a volume written here can be read by
Linux and the other way round: mode `0120777`, directory entry type 7, a target
of up to 59 bytes in the inode's block pointers (a fast link) and a longer one,
up to a block less one byte, in one data block. That block is journalled as
metadata. A fast link's pointers are never read as block numbers
(`libs/ext2fs/src/symlink.rs`); a link with a broken target (empty, too long,
with a NUL or not UTF-8) is `EIO`, never a partial path.

In the ramfs a link is a node whose bytes are its target, charged to its
owner like a file's.

## Through Messenger

| `os.lazy.vfs.v1` | Linux call |
| --- | --- |
| `Symlink(target, path)` | `symlink` |
| `ReadLink(path)` | `readlink` |
| `Stat(path, follow)` | `lstat`, or `stat` with `follow` |
| `RealPath(path)` | libc's `realpath` |
| `SetOwner(path, uid, gid)` | `lchown` |

A Unix socket's `sun_path` is a name the kernel compares, not a file it looks
up, so `bind` and `connect` follow no link in it.

`unlink` and `rename` are native calls already and act on the link. Paths are
absolute, and refusals carry the Linux errno. `idl/vfs.midl` is the interface.

## Tests

`kernel/src/tests/ext2_suite/data_fds/symlinks/` runs every rule above on both
filesystems, through the Linux calls, the native ones and Messenger, with
soaks; `kernel/src/tests/confine_suite/links.rs` has the confined label; `libs/ext2fs/src/tests/symlink.rs` covers the disk
format, hostile links, repair and power cuts.
