# Filesystem: VFS, ramfs, FAT, ext2

**What it is.** The VFS core (mounts, path resolution, permissions, caches) and
its three backends: a read-write ext2 driver, a read-only FAT12/16 driver, and
an in-memory ramfs mounted at `/tmp`.

**Paths.** Every well-known path (`/tmp`, `/data`, the confd store, installed
apps, home directories, `/docs`) and every file the image build places
(`fhs::bin::INIT` = `/system/bin/init`, `fhs::etc::PASSWD`,
`fhs::system::PACKAGES_INDEX`, ...) is a constant in `libs/fhs`, with its target value
from [`filesystem-plan.md`](../filesystem-plan.md) in the doc comment, so the
filesystem overhaul changes a constant instead of chasing literals. Never write
one as a string literal: `python tools/fhs/check_literals.py` (run by CI, tested
by `test_check_literals.py`) fails on a literal outside `libs/fhs`. A deliberate
exception goes in `tools/fhs/allowlist.txt`; test code, comments, generated
files are exempt; byte strings are checked too, so a spawn names its program
by its `fhs::bin` constant (`sys::spawnv`). Linux ABI
synthetic paths (`/dev`, `/proc`, `/etc`, `/bin`) stay in `process/linux`.

**Key files**

| Path | Role |
|---|---|
| `kernel/src/fs/mod.rs` (+ `abi_attr.rs`) | Init/mount, kernel-side `read`/`abi_*` entry points (`abi_setattr*` in `abi_attr.rs`) |
| `kernel/src/fs/vfs.rs` (+ `vfs/{filesystem,meta,path,cache}.rs`) | `Vfs`, resolution; `Filesystem` trait, `Path`, `Id`, permissions and the dentry/inode caches in the submodules |
| `kernel/src/fs/vfs/{attr,setattr}.rs` | Timestamps, the filesystem clock, `SetAttr`; the `chmod`/`chown`/`utimensat` rules (issue #345) |
| `kernel/src/fs/ramfs.rs` (+ `ramfs/{node,capacity,space}.rs`) | In-memory tree; root inode 1 (issue #98); a node and its attributes in `node.rs`; the byte and node caps, filesystem-wide and per owner, in `space.rs` (issue #265: a node and its bytes are charged to its owner, one non-root uid may hold half of either cap, `chown` moves the charge, root is bound only by the filesystem caps) |
| `kernel/src/fs/fat/` | Read-only FAT12/16 on the boot volume (`dir.rs` directory walker, `lfn.rs` long names, `resolve.rs` paths + cache) |
| `libs/ext2fs/` (`no_std` + `alloc`; `lib.rs`, `open`, `io`, `layout`, `blocks`, `indirect`, `truncate`, `state`, `dir`, `attr`, `orphans`, `rmdir`, `file_io`, `links`, `rename`, `readdir`, `format`, `populate`) | Read/write ext2 rev 0/1 (issues #99, #333, #345), the formatter and the image populator, behind a `BlockIo` seam; host tests, a soak and a fuzz entry point (F2) |
| `kernel/src/fs/ext2.rs`, `ext2/fsimpl.rs` | The kernel adapter: `BlockIo` for a `BlockDevice`, the VFS clock and serial lines, the `Filesystem` impl, error and metadata conversion, and the `hidden::PREFIX` orphan rule |
| `kernel/src/fs/overlay.rs` | Copy-up overlay for the Linux ABI root (issue #136) |
| `kernel/src/fs/openfile.rs` | Open files on `/data` for Linux descriptors: in-place I/O, follow renames, unlink-while-open (issue #334) |
| `libs/fhs/` | Every well-known path as a constant (`bin`, `etc`, `share`, `system`, `mount`, `state`, `boot`, `docs`) |
| `kernel/src/fs/copy.rs` | Copies from file to file, see below |
| `kernel/src/fs/vfs/mountops.rs` | Whole-mount operations: `flush`, `sync_all`, `statfs`, `mount_point` |

**VFS semantics** (`vfs.rs`, issue #98)

- The VFS **never follows a symbolic link**: a path is just directory entries,
  and a link in the way is `ELOOP`. The Linux path calls follow links in one
  resolver in front of it (`Vfs::follow`, [symlinks.md](symlinks.md)). `Path`
  folds `.`/`..` lexically and clamps `..` at the root. The VFS itself always
  resolves from `/`: relative names are made absolute one layer up, against the
  per-task working directory (see "Working directory" below).
- Mounts are `(point, Filesystem)`; resolution picks the **longest** mount-point
  prefix, so `/tmp/notes` lands in ramfs while `/tmp2` stays on the root volume.
- Every entry point takes an `Id { uid, gid }` from
  `ipc::credentials` (`Id::current`); ancestors need `EXECUTE` (search) and the
  final node the operation's `READ`/`WRITE` mask. Root (uid 0) bypasses bits
  ([security-model.md](../security-model.md) section 4.1), except that
  executing a regular file needs at least one `x` bit, as on Linux. The sticky bit
  restricts `unlink`/`rename` to root, the directory owner, or the entry owner.
- Caches: `(mount, path) -> ino` dentry map plus `(mount, ino) -> Meta` inode
  map; mutations invalidate the path, its inode, and cached descendants.
  An entry is kept until then, unless its filesystem gives it a lifetime
  (`Filesystem::cache_deadline`): a user-space filesystem's metadata
  (`fs/fuse`, a network share other clients change) is believed for 1 s
  (`fuse::ATTR_TICKS`), so a remote change, or one made through the other
  mount table, shows within that ([smb-plan.md](../smb-plan.md) §3.1).
  `cache_stats()` exposes hits/misses/expiries for tests.
- `Filesystem` trait: `name`, `lookup`/`stat`, `read`, `write`, `truncate`,
  `setattr`, `create`, `mkdir`, `link`, `unlink`, `rmdir`, `rename`, `readdir`,
  `flush`, `statfs` (`StatFs`: magic, block size, block/inode totals and free;
  default `NotSupported`, implemented by ext2, ramfs and the overlay). The VFS
  checks permissions before calling in, so a backend only enforces what is
  intrinsic (e.g. FAT returns `ReadOnly`). `FsError` variants map to errno in
  the Linux layer (`NotPermitted` is `EPERM`, a missing ownership; `Access` is
  `EACCES`, a missing permission bit).

**Attributes** (`vfs/{attr,setattr}.rs`, issue #345)

`Meta` carries `times: Times` (`atime`, `mtime`, `ctime`, whole seconds as
`time_t`). Every backend stamps from one clock, `vfs::now()` (UTC wall time: the
CMOS RTC sampled at boot plus PIT uptime, see `wallclock.rs`), so a write and a `touch` agree; reads never move `atime`
(every mount behaves as `noatime`). FAT and the fabricated ABI entries report
zero.

Mode, owner and times change through **one** trait operation,
`Filesystem::setattr(path, &SetAttr)`. `SetAttr` is the change set: each field
is an `Option`, and `Some` means "in the set", so a value can never be present
without being selected (the set-mask and the values are one thing). The VFS
entry points take an `AttrRequest` (`Mode`, `Owner { uid, gid }`, `Times {
atime, mtime }` with `Stamp::Now`/`Stamp::At`) and turn it into an authorized
`SetAttr` before any backend is called (`vfs::authorize`):

- `chmod`: owner or root, else `NotPermitted`. A caller outside the file's
  group has setgid dropped silently (Linux does the same).
- `chown`: only root changes the uid (the owner may "set" it to itself); the
  owner may set the gid to their own group (no supplementary groups yet) or
  keep it. A regular file loses setuid *and* setgid, root's chown included;
  a directory keeps them. `chown(-1, -1)` changes nothing.
- `utimensat`: both stamps "now" (`touch`) needs ownership or write
  permission; an explicit time, or touching one stamp only, needs ownership.
  Both `UTIME_OMIT` changes nothing.
- every change also sets `ctime` to now.

`Vfs::setattr` needs search on the ancestors like any lookup;
`Vfs::setattr_open` (`fchmod`, `fchown`, `futimens`) skips that walk because the
descriptor was already opened, and applies only the request's own rule.
Afterwards the path and everything cached below it are invalidated (even on
failure: the overlay may have copied a subtree up, renumbering it) and the
backend's fresh `Meta` is cached.

Backends: ramfs stores the fields as given (a write or truncate moves `mtime`
and `ctime`); the overlay copies the node up first, a directory with its
subtree as for any write, and a copy-up keeps the lower node's mode, owner and
times; FAT answers `ReadOnly`; ext2 (`libs/ext2fs/src/attr.rs`) validates the whole change
(ids must fit the 16-bit `i_uid`/`i_gid`, else `Invalid`), then rewrites the
one inode through `write_inode`, so the volume is marked dirty before the
inode reaches the disk and a stop leaves the old or the new attributes, never
a torn inode behind a clean flag. ext2 times are 32-bit: values outside
`0..=i32::MAX` (1970 to 2038) are clamped, as Linux clamps a time a filesystem
cannot hold.

**Mounting** (`mod.rs`)

1. `block::init()` probes devices; each device is tried as FAT
   (`Fat16::open(device)`), then as ext2 (`Ext2::open(device)`). Both readers
   keep the device they were given, so probing one disk never reads another
   (`#244`).
2. The first volume becomes `/`; `mounted` reports whether a volume was found.
3. A fresh `RamFs` is always mounted at `/tmp`, so the VFS is usable even with
   no disk volume.
4. `mount_data_volume` then probes the *remaining* devices (never the root
   device, and never assuming which bus the data disk is on) and mounts the first
   ext2 one read/write at `/data`, in both the native and the Linux ABI table,
   logging `fs: mounted <dev> at /data`. No such device is not an error. This is
   the one place it is mounted; there is no mount syscall.
5. `mount_device(point, device)` is the named-device mount surface (tests).

**Configured layout, flags and partitions** (`fs/{mounts,bootcfg}.rs`,
`vfs/flags.rs`, `block/partition.rs`; plan F1). The steps above are the
*legacy* layout and stay the fallback. If `lazyos.cfg` on the FAT boot volume
names an ext2 root, `mounts::build` instead mounts, in both tables and with the
same volume instances (no overlay):

| Mount | Volume | Flags |
|---|---|---|
| `/` | ext2 whose `s_uuid` equals `root=UUID=...` (any device or partition) | `root_flags`, plus `ro` if the device cannot be written |
| `/boot` | the FAT boot volume | `ro,noexec,nosuid` |
| `/transient`, `/tmp` | one ramfs mounted twice (`Vfs::mount` keys the caches by the first mount of an instance, `canonical_path` names its files for the open-file registry; `OpenFile::path` is that key, `display_path` the name the file was opened by; a filesystem mounted at a second point is not unmounted, and a volume is busy through either name), sticky `1777` root | none |
| `/dev/shm` | a second ramfs, POSIX shared memory ([shared-memory.md](shared-memory.md)), sticky `1777` root, mounted in the legacy layout too | `nosuid` |
| `/home` | optional ext2 chosen by `home=LABEL=..`/`home=UUID=..` | `home_flags` + `nosuid`; absent volume is a log line, and the request is kept for a USB stick that appears later ([usb-storage.md](usb-storage.md): `fs::late`, mounted in both tables once `usbd` serves it) |

There is no `/data` probe in this mode. A config naming a root that is not
found logs `fs: root <uuid> not found; booting the legacy layout` and boots the
legacy layout, which is also the recovery boot. `lazyos.cfg` is `key=value`
lines (`root`, `home`, `root_flags`, `home_flags`; `#` comments; the `limit.*`,
`display.*`, `diag.*` and `image.*` lines are read by their own modules and
skipped here, so a bad one never costs the mount: `image.id=` is the build's
name, `[0-9A-Za-z._-]{1,64}`, logged once as `BOOT:IMAGE:<id>` by
`fs/boot_image.rs`), read through
the FAT backend before any mount, at most 4 KiB, UTF-8, no duplicate keys; any
violation ignores the whole file (`fs: lazyos.cfg ignored: <reason>`).
`bootcfg::parse` is pure so the suite can fuzz it by hand.

`Vfs::mount` takes `MountFlags { ro, noexec, nosuid }`. `ro` makes every
mutating entry point (`write`, `truncate`, `setattr`, `create`, `mkdir`,
`unlink`, `rmdir`, `rename`) answer `ReadOnly` before the backend is called.
`noexec` is enforced by native spawn (`-EACCES`) and Linux `execve` (`EACCES`)
through `fs::mount_flags` / `fs::abi_mount_flags`, checked first. After it
both check `EXECUTE` on the file (`process/exec_perm.rs`): a file without an
`x` bit for the caller (root included) or a directory is `EACCES`, so a `0644`
file someone wrote cannot be started by init or any root service. `nosuid` is recorded and
reported only (no setuid-on-exec exists yet). `/proc/mounts` and `mountinfo`
show the flags. `Vfs::readdir` appends the last component of each mount point
directly below the directory, so `/boot`, `/home`, `/transient` are listed
without the Files app special-casing them.

Whole-disk MBRs are parsed once after the drivers attach
(`block::partition`): every `0x83` or FAT-typed entry that lies inside the disk
and overlaps no other becomes a `<disk>pN` block device (see
[`block-devices.md`](block-devices.md)). The legacy probe looks at whole disks
only, so a partitioned image still boots as today.

**Docs on the OS volume.** The build embeds the repository's Markdown —
every `*.md` under `docs/` recursively, plus the root `README.md` — into the
ext2 OS volume at `/docs/os/<relative path>` (`build_support/docs_embed.rs`,
`fhs::docs::OS_DOCS`), e.g. `/docs/os/architecture/boot.md` and
`/docs/os/README.md`. The Docs app and the Editor read them through the VFS;
names keep their case (ext2 is case-sensitive) and the tree is kept as written.

**Durability** (`fs::sync_all`, `libs/ext2fs/src/state.rs`)

`fs::sync_all()` flushes every mounted filesystem (`Vfs::sync_all`; one failing
mount does not stop the rest). The power path (`process/power.rs`) calls it for
both `shutdown` and `reboot` before the ACPI poke/reset. Native `fsync` (syscall
22) flushes the mount holding its path through the same `Filesystem::flush`.

ext2 keeps no journal unless the volume was given one (`LAZYOS_JOURNAL=1`;
[`journal.md`](journal.md): a journaled volume replays its log at mount and
needs no repair after a crash). Without one, `s_state` says whether the last
stop was clean:

- *dirty first*: the first write of a mount clears the valid bit and flushes
  before anything else is written (if that fails, the change is refused);
- *clean last*: `flush` flushes the device, writes the state saved at mount
  back (valid), and flushes again, so "clean" is never durable ahead of the data;
- a volume mounted unclean (or with the error bit) is logged
  (`ext2: <dev> was not cleanly unmounted`) and stays that way: a clean sync
  restores the mount-time state rather than blessing it. There is no fsck in
  the kernel; the image build is the check. When `cargo build` updates an OS
  volume in place that was not cleanly unmounted, `Ext2::recover`
  (`libs/ext2fs/src/recover.rs`, feature `check`) reclaims its `.unlinked-*`
  orphans and runs the independent checker over the whole volume. If the
  checker finds problems, `Ext2::repair` (`libs/ext2fs/src/repair/`, `no_std`,
  usable by the kernel later) repairs exactly the inconsistencies a crash can
  leave (listed in [`block-cache.md`](block-cache.md#crash-semantics), with
  the repair rules) and the checker runs again. Only a volume it then passes is
  marked clean by the update's closing flush, and the build says what was
  repaired (`re-certified it after repairing 2 leaked blocks (...), 1 link count
  (312: 2->1), ...`). Damage no crash leaves (a reachable block marked free, a
  block claimed twice, a garbled directory, ...) is refused with nothing
  written: that volume, or one with the error bit, stays flagged with a
  `cargo:warning=`, and `LAZYOS_RESET_OS=1` recreates it. Without this one
  unclean stop (a closed QEMU window) would flag the image on every later boot.

Every kernel ext2 mount goes through the write-back block cache
([`block-cache.md`](block-cache.md)): writes stay in memory until a commit,
`flush` writes the cache back before the clean marker, and `fs::flusher`
commits every mount at least every 5 s (the volume stays flagged dirty until a
sync). The loss window after a crash and the inconsistencies an interrupted
writeback can leave are documented there; a failed writeback is reported by
the next `fsync`/`sync` and leaves the error bit in `s_state`.

**Truncate and large files** (`libs/ext2fs/src/{truncate,indirect}.rs`)

`Filesystem::truncate` grows sparsely (no allocation) and shrinks by *detach,
then free*: the inode (or parent table) is rewritten without the pointers before
the blocks go back to the bitmaps, and the bytes about to be cut inside a kept
block are zeroed first. A stop in between leaks blocks (the dirty flag lets the
next recovery reclaim them) but never leaves a block both free and reachable; the kernel
suite sweeps every write of a truncate and an unlink to prove it. The block map
covers direct, single, double and triple indirect blocks with one generic path
walk; files are capped at 2 GiB - 1 (32-bit `i_size`), a write straddling the cap
is short and one past it answers `NoSpace`. Directories still use only direct and
single-indirect blocks.

**Rename** (`libs/ext2fs/src/rename.rs`, issue #407)

A regular file is renamed *new name first*, as Linux's `ext2_rename` does: the
file gains a link, the destination entry is retargeted in place (one block
write; or a new entry is added when there is none), then the source entry and
the extra link go, and only then is the replaced file released. A stop at any
write leaves the file under its old name, its new one, or both (with a link
count of two, so unlinking either is safe), never neither; the worst case is a
leaked link count or an unreferenced victim inode. `confd`'s
write-temp-then-rename store depends on it, and `fs_ext2_confd_store_power_cut_sweep`
cuts the power at every write of a commit to prove it. Directory renames keep
the older remove-then-add order (their link counts carry `..` bookkeeping).

**Hard links** (`vfs/link.rs`, `libs/ext2fs/src/links.rs`, `ramfs/links.rs`, issue #871)

`link`/`linkat` give a regular file another name on ext2 and the ramfs; FAT
answers `EROFS`, a filesystem that holds no links (the copy-up root, a
user-space filesystem) `EPERM`, and two mounts `EXDEV` (also `/tmp` and
`/transient`, two mounts of one ramfs, as Linux compares mounts). `Vfs::link`
checks search on both paths, write on the new name's directory, `EEXIST`,
`EPERM` for a directory, Linux's `fs.protected_hardlinks` (a caller who does
not own the file needs read *and* write on it, and it must not be set-user-ID
or set-group-ID and group-executable), and for a confined label
([process-sandbox.md](process-sandbox.md)) a *write* grant on the existing
name, the most any of its names can give, so a link never reaches through a
granted path what the rules refuse through the old one. The reserved
`.unlinked-*` namespace stays the kernel's: no link is made into it
(`EINVAL`), and a parked file gets no name back (`ENOENT`). `linkat` takes
`AT_SYMLINK_FOLLOW` (without it the link itself gets the name) and answers
`AT_EMPTY_PATH` `ENOENT`, as Linux does for a caller without
`CAP_DAC_READ_SEARCH`. Symbolic links are stored on the same two
filesystems: [symlinks.md](symlinks.md). So are FIFOs, which no file operation
opens: [fifos.md](fifos.md). Both keep extended attributes too:
[xattrs.md](xattrs.md).

`Meta::nlink` is the filesystem's count (`stat`, `fstatat`, `statx` report
it; `1` where nothing counts): a file's names, a directory's `.`, its entry in
the parent and each subdirectory's `..`. A descriptor of a file unlinked
while open reports `0`.

* **ext2.** `Ext2::link` raises `i_links_count` first and puts it on the disk
  (a barrier when cached) before the entry appears, so a cut leaves a count
  too high (a leak the repair reclaims) and never one below the names, for
  every inode that is on the disk: a file no writeback has written since it
  was made has no count there yet and is linked with no barrier
  ([block-cache.md](block-cache.md) "Barriers", `cache/fresh.rs`); unlink
  of one of several names drops the entry before the count. The crash tests
  cut every write, uncached, cached and journaled (`link_crash.rs`,
  `link_journal.rs`), the fuzz model shares one contents between the names of
  a file, and Linux's `EXT2_LINK_MAX` (32000) is `EMLINK`.
* **ramfs.** A directory holds named entries, so a file can have several; it
  goes with its last. A further name costs a node of the filesystem's cap,
  charged to whoever made it, so the per-owner half of the caps (issue #265)
  bounds names too; when the name the node's own charge covered goes first,
  another takes its place and its charge is given back. Its regular files
  are reachable by inode number (`ramfs/nodeio.rs`), like ext2's.
* **Open files.** The registry knows a file by its filesystem instance and
  its node where the nodes are the files (`Filesystem::stable_nodes`: ext2,
  ramfs), not by the name it was opened by (`openfile/registry.rs`), so every
  name of a file opens one entry with one page cache: a shared mapping
  through one name sees stores made through the other, and `flock`/`fcntl`
  locks are the file's (`OpenFile::lock_key`). A name's lookup asks the
  mount table's caches for its inode and confirms a match by the node's
  generation, so a name nothing has open costs next to nothing.
* **Unlink and rename of one name.** A name an open file loses while it keeps
  another is removed outright: no `.unlinked-*` parking, the file goes on
  under its other names and its count says so (what WebKit's blob cache reads
  to delete unreferenced blobs). Only the last name is parked. A `rename` over
  such a name drops that link the same way, and a `rename` between two names
  of one file is a no-op that keeps both (POSIX) and moves no open file's
  name. Each decision and its change run under a lock of the filesystem
  holding the name (`openfile::names_lock`, the filesystem instance's names
  lock described under "The mount table lock"; one mount's round trip holds
  up no other mount), so two unlinks of a file's two names cannot both see the other and free an
  open file. An entry left by a file deleted behind the registry (a native
  unlink) never hides the file that reused its inode number: every open file
  is compared by generation.

Not done: `fchmod`/`fchown`/`futimens` on a descriptor whose name went while
another remains answer `ENOENT` (attribute changes are made by name; the
registry knows no current name of it); the native mount table's cached count
of a file's *other* names can lag after an unlink through the Linux table;
two tasks unlinking two names at once has no test of its own (the names
lock's own soak, `vfs_unlock_names_lock_soak`, races exclusive holders
against shared ones). Tests: `linux_link_*` and `fs_ramfs_link_*`/`fs_ramfs_dir_link_counts`
(`tests/ext2_suite/data_fds/links/`), `linux_filemap_cache_body_blob_links` (WebKit's blob
sequence), `confine_every_vfs_entry_point`, the
`hardlink` ABI fixture, and `cargo test -p ext2fs link`.

**Working directory** (`process/linux/cwd.rs`, `task/cwd.rs`, issue #365)

Each task has a working directory: an absolute, normalized string in
`Task::cwd` (`None` is `/`, so a task that never `chdir`s allocates nothing;
the string is an `Arc<str>`, so `fork` is a reference-count bump). It is
inherited by `fork`/`vfork` and by threads, kept across `execve` (the task is
the same one) and freed with the task; kernel-started programs begin at `/`.

`cwd::resolve_at(dirfd, path)` is the **one resolver** every path-taking Linux
syscall goes through (`open*`, `stat`/`newfstatat`/`statx`, `chmod`/`chown`/
`utimensat` and friends, `mkdir*`/`rmdir`/`unlink*`/`rename*`, `access`,
`truncate`, `statfs`, `readlink`, `chdir`, `execve`): an absolute path ignores
`dirfd`; a relative one joins onto the cwd (`AT_FDCWD`) or onto the directory
the descriptor was opened on, and the result is folded lexically (`.`/`..`,
`..` clamped at `/`) and bounded by `PATH_MAX` (`ENAMETOOLONG`). The VFS below
only ever sees absolute paths. `cwd::read_path` is the matching reader for the
user string (`EFAULT`/`ENAMETOOLONG`).

- `chdir`/`fchdir`: the target must exist (`ENOENT`), be a directory
  (`ENOTDIR`) and pass the caller's *search* permission (`EACCES`, on the
  target and every ancestor); `fchdir` takes a directory descriptor (`EBADF`
  for a closed one, `ENOTDIR` for anything else). A failure leaves the cwd
  alone.
- `getcwd` returns the byte count including the NUL (the raw syscall's
  contract), `ERANGE` when the buffer is too small, `EFAULT` for a bad buffer.
  `/proc/self/cwd` (`readlink`) reports the same string.
- **A removed cwd.** Nothing pins the directory, so `rmdir` of somebody's cwd
  succeeds (`rmdir(".")` itself is `EINVAL`). Afterwards `getcwd` is `ENOENT`
  and every relative lookup fails with `ENOENT` because the absolute path no
  longer exists; `chdir` to an absolute path recovers. Because the cwd is a
  path rather than an inode, a directory re-created under the same name is the
  cwd again, and `chdir("..")` from a removed directory goes to the lexical
  parent (Linux answers `ENOENT`). `/tmp`, the overlay root and, since
  the ext2 `rmdir` (`libs/ext2fs/src/rmdir.rs`), `/data` can lose a directory.
- `a/..` never checks that `a` exists or is a directory, which differs from
  POSIX. (Where `a` is a link the Linux calls leave its target's directory, as
  POSIX says; [symlinks.md](symlinks.md)).

**The mount table lock** (`vfs/table.rs`, `fs/tables.rs`, `fs/waits.rs`)

A `Vfs` keeps its mounts, dentry and inode caches and umask in one `Table`
behind a `YieldMutex`, and the globals `FS`/`ABI_FS` are only pointers to an
`Arc<Vfs>` (held long enough to clone it). The table lock is held for what the
table answers by itself, never across a call into a filesystem that opted in
(`Filesystem::calls_unlocked`; FUSE so far). Such a call goes in three steps:

1. walk the permissions (every component a cache hit: one hold of the
   lock for the whole walk, `vfs/walkcache.rs`; else each component a cache
   hit under the lock or a lookup made the same way as the call below), note
   the table's layout
   number, then under the lock resolve the path to a `Pin` if the layout has
   not moved: an `Arc` of the filesystem, the relative path, the mount flags
   and a `Token` (the layout and the filesystem's cache generation);
2. release the lock and call the filesystem (`Vfs::call`, which counts the
   call in `vfs::calls_in_flight`);
3. take the lock again and insert what the call learned only if the token is
   still fresh; a mutation that finds it moved drops its paths instead.

Every mount and unmount bumps the layout; every cache change a mutation makes
bumps its filesystem's generation, after its fs call has finished, so a
lookup that read before the change never inserts it. Mount indices are never
carried across an unlock: a caller re-resolves and checks it reached the same
instance (`Arc::ptr_eq`). Every mount and unmount is also logged with its
mount point (the last 32). If one covering the operation's path (at the
path or above it) happened between the permission walk and the pin, the
operation starts over (`Vfs::guarded`, at most 64 times, then `Io`); a
change elsewhere in the table restarts nothing, so churn on one mount cannot
push operations on another into `Io`. Only when the log no longer reaches
back to the walk does an unrelated change restart it. `stat`, `access` and
`mkdir`'s "exists" answer come from the walk alone, and they too are given
only if no covering change happened during it. A filesystem that did not opt
in is still called with the table held, but the walk takes the table per
component and the call takes it again, so another task can act between
them whenever one of those takes parks on a contended table. The
names lock below closes that gap for every filesystem.

**The names lock** (`vfs/nameslock.rs`, `Filesystem::names`). Each ext2,
ramfs and FUSE instance, and the legacy layout's writable copy-up overlay
(its upper layer's), has a shared/exclusive lock over its names. `unlink`,
`rename`, `rmdir` and `link` hold it exclusive around their decision and
their change (`openfile::names_lock`; a native one takes the native table's
instance, the one its `Vfs` call pins, `native_names_lock`), and each try of
the `Vfs` call holds it again on the instance it pins
(`Vfs::guarded_change`). A rename whose two names are on two
instances is refused with `EXDEV` once it holds its target's lock, before
it looks for open files under the source (a mount change landing after
that makes the look fail with `Io`; a link takes no second instance's, so
it is refused after its own checks, `EEXIST` first). Where the two tables
put different instances at a native name (the legacy layout's ABI root is
an overlay over the native root volume), a native name change leaves the
open-file registry, which is kept by ABI names, alone, and is refused with
`ETXTBSY` over a running program it could not park. That check goes by the
name alone (it holds the native instance's names and takes no other's), so
it also refuses a native name the overlay has since copied up while a
program runs under the ABI name. A task that decided
about open files under one instance's lock gets `Io` when a mount change put
another instance at the path, rather than removing a name whose opens it
never looked at. On every filesystem with a names lock,
whether it is called with the table or without it, every checked operation
holds the lock shared from its walk through its call and its cache update
(`Vfs::guarded_hold`): read, write, truncate, readdir, create, mkdir,
`open_node`, the attribute changes (chmod, chown, utimes: walk and call in
one `Vfs::guarded` try), stat and access. A Linux open keeps the hold its
own walk took (`Vfs::open_node_as` returns it) until the file is in the
open-file registry. The last close of an unlinked file reads its hidden name
under the exclusive hold before removing it: an `rmdir` may have moved it to
the mount's root meanwhile, and a rename that parked it and then failed may
have put it back under its name (then there is nothing to remove); a
removal refused (`Io`) is queued, by file, for the next one or the next
`sync`. One mechanism covers them all,
rather than holding the table across a whole operation, which would undo
the release for FUSE and hold every mount's callers behind one call.

An open holds it shared from its walk through `open_node` and its
registration in `openfile::registry` (`OpenFile::open_as`, `vfs/open.rs`).
The walk checks only the way there (search on every ancestor, a confined
label's gate); the file's own bits are checked on the node the backend
opened, with that node's metadata (`Filesystem::open_node_meta`, one FUSE
lookup), so even a name changed under it hands over nothing unchecked. After `O_CREAT` made the file, the open skips that
check only for the file the create made (`vfs::Created`: the filesystem
instance and the node, an inode number with its generation, opened under
the create's own hold; the number alone on a backend without nodes). A
rename may have put another user's file at the name in between, or a file
that reused the number (ext2 hands a freed number to the next file, with a
new generation), and that file is checked by its own mode. So does a
nodeless open file's operation by name (`Inode::named`, including the
deferred write of a mapped page). So no rename puts another file under a
name between its check and its call or open, and no unlink decides "not
open" while an open is between its call and its registration. A task's
nested holds are granted at once, and a waiting writer keeps new readers
out. A task takes it exclusive before any shared hold, never shared first
(two tasks upgrading would wait for each other; debug builds assert it).
A task never waits for one instance's lock while it holds another's: it
gets the second if it is free at once, else `Io` (another's exclusive
beside an exclusive is always `Io`, the rule above). Two tasks each
holding one and waiting for the other's would otherwise hang both volumes,
and a waiting writer can close such a cycle through shared holds. The
registry's lookup for an unlink or a rename over an open file reports that
`Io` instead of "not open". Holds are counted per task in atomics (no
global list), and a task being killed stops waiting. Order: names, then a
mount table, then an ext2 gate, then the task table. A FUSE
daemon that touches its own mount while it serves a request already
deadlocks on the provider's one request slot, so the names lock adds no new
deadlock. Such a wait ends at the request's timeout.

**Queued FUSE requests.** Path operations on one FUSE mount queue on
its provider's request slot, not on the table. They queue first come
first: each takes a ticket, and only the front one takes the slot. A
request's reply budget (10 s, 45 s for a stick's reads, writes and
flushes) starts when it takes the slot. Its wait for the slot fails when
the slot stops changing hands for a window (the stick's budget on a
`/media` mount, a request ahead may have it), or after one window for each
request ahead of it when it came. A task being killed stops waiting at
once. A failed wait does not count toward the provider's death (two reply
timeouts in a row), and it bounds how long a request queued behind another
user's stream of requests can hold the mount's names lock shared.

Unmount is lazy, like Linux's `MNT_DETACH`: the mount leaves the table at
once, a call already pinned finishes against its `Arc` (a departed FUSE mount
fails it through `fuse::provider_gone`), and the filesystem is dropped with
its last pin. What is no longer atomic on an opted-in mount: a
check-then-act sequence of two calls (stat, then write), as across the two
tables, which mount the same volumes. Within one operation the names lock
keeps the permission walk and the call together, and an open file without a
node (FUSE) runs each operation by its name under that lock
(`Inode::named`), so it never acts on whatever took its old name.

Whole-mount work runs outside the table as well: `Vfs::sync_all`, the
flusher's writeback and `flush` take the table only to copy the list of
mounts, then call each filesystem with no table held and are counted only as
calls in flight (`InFlight`).

**Not opted in yet: ext2.** Without the table, two races became reachable
within one table (a multithreaded Linux program). A rename could land between
a walk and its call. An ABI open waiting on the volume could also register
after an ABI unlink decided nothing was open. The names lock above closes
both, and ext2 already holds it, so returning true from its
`calls_unlocked` should be sound. The flip still needs its own
measurement. A held shared names lock makes an unlink on the volume wait for every call
in flight on it, which is what that measurement must weigh.

The block-provider guard of issue #704 (`fs::any_vfs_locked`, a provider's
native fs call answers `EAGAIN` while a requester may be waiting for it)
also counts calls in flight, since a requester parked in a provider holds no
table any more. Waits for a table or an ext2 gate of 1 ms or more print
`FS:WAIT lock=vfs|abi-vfs|ext2 us=.. task=.. holder=..` (budgeted), and
the flusher prints the running totals as one `FS:WAITS` line every 30 s.
Tests: `vfs_unlock_suite` (a stub filesystem that stalls or re-enters the
VFS; mount churn under walkers; a soak with leak checks; a non-root walk
across a remount to another user's `0700` root, `layout.rs`; lookups parked
across or straddling a mutation and two writers on one file, `stale.rs`; a
rename, an unlink and a non-root open racing a rename, held off by the
names lock, `names.rs`, and its soak, `names_soak.rs`; an unlink across a
remount of its mount, `layout.rs`; an `O_CREAT` open whose new name was
renamed over before the open, `created.rs`; on a real ext2 volume as uid
1000, a read, a write and an open parked between walk and call
(`vfs::walked`) while another user's secret is renamed over the name, and
an `O_CREAT` open whose inode number was reused, `on_ext2.rs`, and the
read race on the overlay; two renames crossing two instances in opposite
directions and the refusal of a second instance's lock with and without
contention, `across.rs`; a soak on real ext2 by uids 1000 to 1002 and 2000
renaming, unlinking, reading and opening shared names, with leak checks,
`ext2_soak.rs`; a last close landing inside an unlink or a rename over the
file, and a killed task's last close while another holds the names,
`orphans.rs`),
`fuse_daemon_served_with_tables_free`, `fuse_queued_*` (a slow daemon's
queue, a starved waiter, a killed one) and `fuse_queue_soak` (kernel
threads queued on one provider: the front waiter and then the last of
three are doomed, then waiters wherever they stand, across a
re-registration).

**Two mount tables** (`mod.rs`, `mounts.rs`, issue #136)

Native tasks use the raw table (`FS`); the Linux ABI gets its own table
(`ABI_FS`, reached through the `abi_*` helpers). In the configured layout both
tables mount the same volume instances with the same flags, so there is no
overlay and ABI writes land on ext2. The rest of this section describes the
**legacy layout only** (no `lazyos.cfg`, or its root not found), where the
native table has the boot volume exactly as its backend presents it and the
ABI's `/` is an **overlay**:

| ABI mount | Lower | Upper | Lifetime |
|---|---|---|---|
| `/` | boot volume (FAT, read-only) | private ramfs | kernel heap; discarded on reboot |
| `/tmp` | — | the same ramfs the native table mounts | kernel heap; shared with native |

Reads fall through to the lower layer; the first write, `mkdir`, `rename`, or
`rmdir`/`unlink` copies the node up (recursively for directories) and later
operations use the upper copy. `readdir` unions both layers: upper entries win,
and **whiteouts** hide lower names removed or renamed away. The FAT image is
never written, and native tasks do not see ABI writes; upper-layer inodes carry
the top bit set so the two layers cannot collide in the caches. The upper layer
is capped (`MAX_UPPER_BYTES`, `MAX_UPPER_NODES` in `overlay.rs`); exceeding
either answers `NoSpace`/ENOSPC. The Linux `openat`/`mkdirat`/`unlinkat`/
`renameat` flags (`O_CREAT`, `O_EXCL`, `O_TRUNC`, `O_APPEND`, `O_DIRECTORY`,
`AT_REMOVEDIR`) are honoured in `process/linux/path.rs` and `process/linux/pathops.rs`; `mkdir`(83), `rename`(82),
`unlink`(87), `rmdir`(84) and the `*at` variants are wired to the `abi_*`
surface. Since issue #265 a regular file on *any* mount (the overlay root,
`/tmp`, FAT and ext2 alike) opens as a read-through `OpenFile` descriptor
(below, `fs::abi_read_through`); only fabricated entries (`/proc`, `/etc`
maps, applet aliases off a persistent volume) and directory streams are still
snapshots. A snapshot descriptor is one open file description (`task/snapshot.rs`:
the snapshot, the offset and the path, access mode and `O_APPEND` the open
recorded) that `dup`, `dup2`, `fcntl(F_DUPFD)`, `fork` and `execve` share, so
`prog >/tmp/out 2>&1` writes stdout and stderr at one offset and a child writes
through a descriptor its parent opened. Descriptor writes update the backing
file and patch the description's snapshot, so it reads back its own writes;
unlinking while a descriptor is open keeps the snapshot readable (a later
write through the orphan answers ENOENT).

**Linux descriptors on `/data`** (`openfile.rs`, issue #334)

No mount hands a Linux program a snapshot of a regular file any more (the
overlay root and `/tmp` did until issue #265): the copy would be bounded by the
kernel heap, cost the whole file per open, and a second opener could not see
the first one's writes. An `OpenFile` is a path, a node,
an offset and an access mode. The node (`vfs/node.rs`, docs/performance-plan.md
P5) is the file as its filesystem names it, resolved once at `open`: on ext2 an
inode number and its generation (`ext2fs::FileHandle`; the generation advances
every time the inode is allocated, so a handle on a deleted file never reads the
file that reuses its inode, and answers `ENOENT` instead). `read`, `write`,
`pread64`, `pwrite64` and `fstat` go to the node, with no path walk, permission
walk or mount lookup per call (a write refreshes the table's cached metadata of
the path); `ftruncate` and `fsync` still go to the VFS through the `abi_*`
helpers (see [processes.md](processes.md) for the syscall side), as does every
call on a filesystem without nodes. The program loader opens its image the same
way (`process::image::VfsFile`). The registry of open files knows a file by its
node where the nodes are the files (ext2, ramfs: "Hard links" above), so every
name of one file shares one entry, and keeps each one meaning "the file I
opened" (a name handed to another file behind the registry's back, by the
native VFS, makes the old entry give the name up, so a new open gets the new
file):

- `rename` (`abi_rename`) retargets every open file at or under the old path, and
  first parks a file it is about to replace (restoring it if the rename fails);
- `unlink` (`abi_unlink`) of an open file's last name renames it to
  `<dir>/.unlinked-<n>` instead of freeing it, and the last close deletes that
  entry (all opens of one file share one registry entry, so the last one out is
  known). A stop in between leaves the hidden entry behind, the equivalent of an
  orphan inode. A name of a file that keeps another is removed outright.
  A last close that lands after the unlink found the file open but before it
  was parked removed nothing: the parking sets its flag and then looks at the
  open count, the close counts down and then looks at the flag, so one of the
  two always removes the name (a rename puts the closed file back under its
  name and replaces it as any closed file). The close removes it under the
  names lock and waits for it even when its task is being killed; a close
  whose hold is refused (its task holds another instance's) leaves it to the
  next removal.
  The prefix is **reserved**: `open(O_CREAT)`, `mkdir` and `rename` onto a
  `.unlinked-` name answer `EINVAL` (`fs/hidden.rs`), so only the kernel makes
  one and reclaiming by name can never touch a user's file.
- `rmdir` (`abi_rmdir`, issue #612) of a directory whose only entries are such
  parked files succeeds, as on Linux where they have no name: they move to
  `<mount root>/.unlinked-<n>` first (where the reclaim still finds them) and
  move back if the removal is refused. Any other entry, or a reserved name no
  open file owns, still makes the directory `ENOTEMPTY`.
- **Orphan reclaim** (`libs/ext2fs/src/orphans.rs`, issue #346): `mount_data_volume`
  (and `mount_device`) call `Ext2::reclaim_orphans` before the volume is
  visible, and log `fs: /data: reclaimed N orphaned files`. It runs only when
  `s_state` says the volume was not cleanly unmounted, so a clean mount pays
  nothing. The walk is bounded (4096 directories, depth 32), never enters a
  reserved-name directory, and deletes only a regular file (checked from the
  inode mode) whose name has the prefix. Deleting a reserved name runs
  **name last** (free the blocks it reaches, clear the inode, free the inode,
  then remove the entry, each step skipping what an earlier run finished), so a
  stop anywhere, including inside the reclaim, leaves a name that the next
  mount finishes. (Ordinary unlink drops the name first and can strand blocks
  or an inode with no name to find them by.) Free counters can still lag the
  bitmaps after a stop, as for any write; nothing recomputes them at mount. Known
  gap: an orphan on a volume left flagged clean (a `sync` after the unlink, then
  a power cut before another write) is skipped until the next unclean mount;
  it costs space, not consistency. The kernel suite covers this with a cut at
  every write of the last-close delete and of the reclaim
  (`fs_ext2_orphan_*_crash_sweep`) and a random-cut soak.
- open files run as root after `open`, which checked permissions once.

`fsync` flushes only the mount holding the file (`Vfs::flush`); `sync` and the
shutdown path flush every mount (`Vfs::sync_all`). Open, write, close, unlink
cycles are soaked in the kernel suite (`linux_data_soak_*`) and must return every
block, inode, descriptor and registry entry.

**Copies inside the kernel** (`fs/copy.rs`). `copy_file_range`
(`process/linux/filecopy.rs`), `sendfile` and, for native programs, `CopyRange`
of `os.lazy.vfs.v1` move bytes from one open file to another, 256 KiB at a time,
without a program's memory in between. Between two pieces interrupts and other
tasks get their turn, and a task that is being ended stops. One that serves a
disk gives no turn and copies one piece a call, or it could wait for itself. The files may lie on
different filesystems, and a memfd is as good as a file. Access was decided when
the files were opened, and `CopyRange` opens both as the caller. A range is not
copied onto a part of itself; on a FAT volume, where a file is known by its name
only, two names that may be one file count as one. What goes to a pipe that does not wait and has no
room stays in the file. A file that was read as a whole when it was opened (the
recovery layout) is a source for `sendfile` only. Tests: `linux_copy_file_range*`,
`linux_sendfile*` and `linux_vfs_service_copy_range`
(`tests/ext2_suite/data_fds/copying.rs` and `copying/`).

**Backends**

| Backend | Status | Notes |
|---|---|---|
| `ramfs` | read/write | `BTreeMap` of nodes, ordered named entries (hard links), files reachable by node, owner/mode stamped by VFS |
| `fat` | read-only | FAT12/16, MBR partition, sector reads via the block layer; VFAT long names and nested subdirectories, ASCII case-insensitive; inode = on-disk entry position (root = 1); resolved-path cache |
| `ext2` | read/write | 1/2/4 KiB blocks, group bitmaps, direct + single/double/triple indirect, truncate, clean/dirty state; rejects unknown incompat features and htree directories; optional internal JBD2 journal ([`journal.md`](journal.md)); hard links and symbolic links; no device nodes |
| `overlay` | read/write (copy-up) | Linux ABI root only; lower is any read-only backend, upper is ramfs |

- ext2 keeps free counters in sync, stamps timestamps from the wall clock
  (`vfs::now()`), and `flush()` flushes the device and marks the
  volume clean (see Durability). Only one block-sized buffer is live per helper and every loop is
  geometry-bounded, so a malformed image cannot hang the kernel.

**Invariants / decisions**

- Kernel helpers (`fs::read`, `fs::abi_*`) stamp the **current task's**
  credentials, so permission checks apply to the native loader as well as
  Linux syscalls.
- FAT stays the boot/recovery format (`/boot`: the kernel and `lazyos.cfg`);
  ext2 is the writable root ([platform-plan.md](../platform-plan.md) section
  4.4).
- Writes need virtio-blk (ATA is read-only in practice); virtio-blk is the
  default QEMU attachment since F1.
- ext2 is **case-sensitive**: a lookup must spell a name exactly as the image
  build stored it, so callers take names from `libs/fhs` (`fhs::bin::BUSYBOX`
  is `/system/bin/busybox`, `fhs::docs::README` is `/docs/os/README.md`)
  instead of relying on the case folding FAT gave. Nothing folds case:
  the Linux loader maps an applet-shaped name to `/system/bin/<name>` as typed
  (`process/linux/path.rs`), and native `execve` (`process/linux/native.rs`)
  compares names byte for byte, so `TOP` and `top.elf` are not found.

**The OS image (F2).** `cargo build` writes `target/lazyos.img`; `build.rs`
composes it from the bootloader's BIOS part and an ext2 OS volume written by
`libs/ext2fs`, the same code the kernel mounts it with.

| Region | Contents |
|---|---|
| LBA 0 | MBR: entry 1 stage 2 (type 0x20), entry 2 the FAT `/boot` (type 0x0C), entry 3 the OS volume (type 0x83) |
| LBA 1 .. | Stage 2 and the FAT `/boot`: the kernel and a generated `lazyos.cfg` (`root=UUID=<os volume uuid>`, `home=LABEL=lazyhome`) only |
| LBA 131072 (64 MiB) .. | The ext2 OS volume (`LAZYOS_OS_SIZE`, default `512M`, minimum `128M`; the image is that offset plus the size) |

The geometry is fixed so an update never moves data; the build fails when the
FAT partition ends past LBA 131072. Everything except the kernel and
`lazyos.cfg` goes onto the OS volume through the `Sink` trait in
`build_support/os_image.rs`: each embed module (`drivers`, `docs_embed`,
`rhai_embed`, `lazyrad_embed`, `xui_embed`, and `build.rs` itself) keeps its
selection logic and only its sink changed, to an OS file list
(`OsFile { path, source, mode }`; the mode follows the directory: 0755 under
`/system/bin`, 0644 everywhere else, all root-owned).
`build_support/os_layout.rs` is the declarative directory table, and an update
applies each directory's mode and owner again so an image converges to it:

| Path | Mode, owner | What |
|---|---|---|
| `/boot`, `/home`, `/transient` | 0755 root | mount points |
| `/system` (`bin`, `etc`, `share`, `packages`) | 0755 root | the build's files; `packages` holds the core packages |
| `/conf` | 0700 root | `confd`'s store (`fhs::state::CONF_ROOT`); only `confd` reads it |
| `/accounts` | 0700 `_accounts` (908) | the account database `/accounts/db` (`fhs::state::ACCOUNTS_DIR`, `libs/accountdb`); only `accountsd` reads it ([accounts-plan.md](../accounts-plan.md) U1) |
| `/conf/svc` | 0700 root | non-key/value service state, `<service>/` each, made by its owner |
| `/logs` | 0750 root | `logd`'s journals (`libs/logstore`) and `pkgd`'s `pkg.log`: everyone's activity, so not world-readable |
| `/apps`, `/docs/apps` | 0755 root | installed apps and their documentation, written only by `pkgd` |
| `/home/<name>` | 0700, the account's uid:gid | one per account of the seeded account database whose home is `/home/<name>` (`fhs::home_of`, `accounts_seed::homes`), a seed directory an update never re-creates or re-chowns; accounts made at runtime get theirs from `init.Home`; a mounted home volume hides them |
| `/data` | 0755 root | transitional: nothing new is written there (`lazyrad` writes the user's home since F4); F7 removes it |

Apart from `accountsd` (`_accounts`), those services run as uid 0 today; when
#446/#447 give each its own uid, the owners follow. F4 stopped seeding `/data/home/<user>` and `/data/tmp`: an
update removes them only when empty, so a user's files there survive until F7
(`build_support/tests/f4_layout_tests.rs`). Since F3
every file sits below one of these directories: programs in `/system/bin`
(`fhs::bin`), the core packages in `/system/packages` (F5: the desktop apps,
which `pkgd` installs into `/apps`), `passwd` in `/system/etc`, `mime.types`, the
samples (`/system/share/samples`) and the lazyrad projects
(`/system/share/lazyrad`) in `/system/share`, the documentation in
`/docs/os`. The root holds directories only; an update of an F2 image deletes
the old flat names because the old manifest lists them and the new one does
not (`build_support/tests/f3_layout_tests.rs`).

*Create versus update.* `/system/.image-manifest` (one `d <path>` or `f <path>`
line per directory and file the build placed, sorted) is the only record of what
an update may replace or delete. `build_support/os_image.rs::plan` decides:

1. **Create** when the image is missing, `LAZYOS_RESET_OS=1` is set, or it fails
   validation: MBR signature, entry 3 of type 0x83 starting at LBA 131072, a
   file length equal to the offset plus the entry's size, the ext2 magic (the
   volume opens through `libs/ext2fs`), and a readable, well-formed manifest. A
   failure prints a `cargo:warning=` with the reason, never silently. A new
   random UUID is generated, the volume formatted and populated, and the result
   written to `target/lazyos.img.tmp`, then renamed over the image.
2. **Update** otherwise, keeping the UUID: rewrite LBA 0..131072 (the MBR with
   all three entries, stage 2, the FAT with a `lazyos.cfg` carrying that UUID),
   open the volume, delete the old-manifest paths the new list lacks (files are
   unlinked, directories removed only when empty), write a manifest that lists
   the old paths *and* the new ones (so an update that dies halfway leaves
   nothing the next one cannot find), write every file of the new list that is
   not already there byte for byte (truncate + write; one already there only
   gets its mode and owner), write the final manifest last, flush. A path in
   neither manifest is never touched, which is what preserves `/apps`, `/conf`,
   `/logs`, `/docs/apps`, `/home`, `/data` contents and anything a user created.
   The one exception is a full volume: when an update runs out of room, the
   files in `/system/{bin,lib,share,packages}` and `/docs/os` (the trees only
   the build writes) that neither manifest lists (what an older build left
   when it died before it wrote its manifest) are removed and the update runs
   again; with none to remove the build fails, saying how big the volume is and
   how to make a larger one. The image file is written without `fsync` (QEMU
   reads it back through the host's cache) and is sparse on NTFS, so extending it
   does not write the zeros between its end and the last block group.
3. A different `LAZYOS_OS_SIZE` on a valid image is an error that says to set
   `LAZYOS_RESET_OS=1` (no resize). An update opens the file exclusively and
   fails with a "stop QEMU and retry" message when something holds it.

CI is hermetic: every workflow that builds an image sets `LAZYOS_RESET_OS=1`
(`image.yml` also builds without it to check the in-place update). Host tests:
`cargo test -p build-support-tests` (layout table, manifest diff with a user
file outside the manifest surviving, the 64 MiB guard, validation failures
leading to create, locked image, size change) plus an ignored test that checks a
real image with the independent checker in `libs/ext2fs`
(`LAZYOS_CHECK_IMAGE=target/lazyos.img cargo test -p build-support-tests --
--ignored`); `tools/ci/check_os_image.sh` runs `e2fsck -fn` and `debugfs` over a
fresh and an updated image. `cargo run -q -p ext2fs --example osread -- IMAGE
cat|stat|ls PATH` reads the OS volume of an image from the host, read-only (the
shutdown harness reads `/logs` with it, which is root-only in the guest).

**The home volume (host tooling).** `target/home.img` is a persistent ext2 image
(label `lazyhome`, found by `home=LABEL=lazyhome`) with one `<user>/` directory
per demo account at its root (0700, the account's uid:gid) and no `/home` or
`/tmp`. `tools/mkdisk/` formats
it in pure Python (Windows has no `mkfs.ext2`): `python -m tools.mkdisk PATH
--home-volume`. `tools/run_demo.py` creates it on first use (1 GiB, sparse; an existing
smaller image is not resized, `--reset-home` recreates it) and attaches it as a
second `virtio-blk-pci` device; flags are `--home-disk PATH`, `--no-home-disk`
and `--reset-home` (confirmation prompt unless `--yes`), and `--reset-os` sets
`LAZYOS_RESET_OS=1` for the build. `qemu_shot.py`/`qemu_session.py` accept
`--home-disk PATH` (off by default so CI stays hermetic), and the launcher GUI
has a "Home volume" group. Without a home disk `/home` is a directory on `/`.
`--data-disk` attaches a second ext2 volume (mounted only in the legacy layout).

*Persistence rule.* The OS volume and the home volume survive runs and
rebuilds: a rebuild updates the OS volume in place and launchers create
`home.img` only when it is missing. Reset (`LAZYOS_RESET_OS=1` or
`--reset-os`; `--reset-home`) is explicit, erases everything and rewrites the
seeded layout.

**Status.** Working: the build-made image (FAT `/boot` + ext2 OS volume,
created or updated in place), ramfs `/transient` and `/tmp`, ext2 read/write,
permissions, caches, `umask`, `chmod`/`chown`/`utimensat` on every writable
backend, the Linux ABI sharing the same mounts, an ext2 root with truncate and
large files, synced on shutdown, and Linux descriptors that read and write it in
place (`pread64`/`pwrite64`/`ftruncate`/`fsync`/`sync`/`statfs`). The in-kernel
suite (`fs_ext2_*` over a `FakeDisk`, plus the `libs/ext2fs`-built root mounted
from a `lazyos.cfg`) holds the correctness, crash-ordering and soak coverage.
The services live on the tree: `confd` in `/conf` (seeded once
from `/data/confd`), `logd` journals and `pkg.log` in `/logs`, `pkgd` in `/apps`
and `/docs/apps`, `lazyrad` in the user's home (`$HOME/projects`,
`$HOME/.apps/lazyrad`, an installed app's `$HOME/.apps/<system_name>`). Open:
cross-mount rename, resizing an existing OS image, and F7
([filesystem-plan.md](../filesystem-plan.md)): removing `/data`, the legacy
layout and its copy-up overlay.
