# Block cache: write-back caching for ext2

**What it is.** A write-back cache of filesystem blocks inside the ext2 driver
(`libs/ext2fs`), used by every real ext2 mount in the kernel and by the host
image build. Writes stay in memory until a *commit* writes them back in a
crash-safe order, coalesced into large requests; reads are served from memory,
with read-ahead on sequential misses.

**Key files**

| Path | Role |
|---|---|
| `libs/ext2fs/src/cache/mod.rs` | `BlockCache`: slots, CLOCK eviction of clean blocks, read-ahead, dirty limit |
| `libs/ext2fs/src/cache/range.rs` | run reads: cached blocks copied, uncached stretches in one request, large files past the cache |
| `libs/ext2fs/src/read_run.rs` | `read_data`: the block map with a pointer-table memo, runs of contiguous blocks |
| `libs/ext2fs/src/cache/flush.rs` | writeback: dirty blocks sorted by (phase, block), runs coalesced into vectored requests |
| `libs/ext2fs/src/cache/trickle.rs` | early writeback at the end of a file write: fresh blocks on a plain volume, file data on a journaled one, a bounded batch at a time |
| `libs/ext2fs/src/cache/targeted.rs` | writeback of a subset: one file for `fsync`, the blocks one operation changed for a barrier, widened by what they depend on |
| `libs/ext2fs/src/cache/roles.rs` | the five writeback phases and the metadata map read at mount |
| `libs/ext2fs/src/cache/memory.rs` | `CacheMemory`/`CachePage` (where pages come from), `CacheConfig`, `HeapMemory` |
| `libs/ext2fs/src/commit.rs` | commits, deferred frees, write-back error reporting, `writeback()` |
| `kernel/src/fs/ext2/cache.rs` | frames as cache pages, the size knob, the kernel `writeback` |
| `kernel/src/fs/flusher.rs` | the periodic flusher (every 5 s) and the memory-pressure hook |
| `kernel/src/block/virtio.rs`, `virtio/plan.rs` | vectored requests: a segment list as page pieces the device reads and writes directly, 256 KiB per request |
| `kernel/src/block/stats.rs` | per-device request counters (`block: virtio0 reads N ... writes M ...`) |

## Why, and why in the ext2 driver

Measured before the cache (WHPX, desktop image, first boot): provisioning the
ten core packages (~30 MB into `/apps`) took **139.6 s** of `pkgd` time and
`PKGD:PROVISION:DONE` came 146.8 s after QEMU started; the disk saw 79 705
read and 52 044 write requests. Each allocated block cost about six
synchronous writes (bitmap, group descriptor, superblock, zeroing, data,
inode/indirect) and eight reads, each one a VM exit. The host benchmark
(`cargo test -p ext2fs --release bench -- --ignored --nocapture`, a 30 MB tree)
showed the same shape: 49 570 writes and 66 182 reads for 8 189 blocks.

The cache lives in the driver, not under it in the block layer, because only
the driver knows two things the crash ordering needs: which blocks are
metadata of which kind, and which blocks were just allocated. A block-layer
cache below every filesystem would have to write back in an arbitrary order
(or not at all until sync), and ext2 has no journal to repair the result. One
implementation also serves the kernel, the host image build and the host
tests. The kernel's part is small: memory, the flusher, and vectored virtio
requests.

FAT `/boot` and the read-only ATA fallback bypass the write path (FAT is read-only and
small; an ext2 volume on ATA mounts read-only and uses the cache for reads).

## How it works

- **Pages.** Each cached block owns one 4 KiB page from the host's
  `CacheMemory`. The kernel hands out whole physical frames, reached through
  the physical-memory window (the kernel heap only holds a 16-byte handle per
  page and the index). A failed page allocation is not an error: the cache
  recycles one of its own.
- **Size.** Kernel default: 1/32 of RAM per volume, clamped to 1-32 MiB (about
  7 MiB on the 256 MiB QEMU guest). `LAZYOS_BLOCK_CACHE_KB` fixes it at build
  time (`0` mounts uncached; touch `kernel/src/main.rs` after changing it). The
  cache takes no new frames while fewer than 1/16 of all frames are free.
  Host build: 64 MiB of heap.
- **Reads** (docs/performance-plan.md P5) come in runs: `read_data` maps the
  file's blocks with a memo of the last pointer table (one table read per
  1024 blocks instead of one per block) and hands each run of physically
  consecutive blocks (up to 1 MiB) to `read_range`. Cached blocks, dirty ones
  included, are copied from their pages. An uncached stretch is read in one
  request into cache pages (the blocks wanted, plus up to 64 blocks of
  read-ahead when the miss lands within 64 blocks past the previous one), or,
  for a file of 8 MiB or more and a stretch of at least 64 blocks wanted
  whole, straight into the caller's buffer (`bypassed` in the counters): a
  block that is not cached is current on the disk, so this is exact, and
  streaming a large file neither evicts the working set nor pays a copy.
- **Writes** copy into the page and mark it dirty. A block the driver just
  allocated is installed as a zeroed *fresh* page (no I/O) instead of being
  zeroed on disk.
- **Eviction** is CLOCK over clean blocks. A dirty block is never dropped.
- **Writeback** writes *every* dirty block, phase by phase, each phase sorted
  by block number and cut into runs of consecutive blocks of at most 256 KiB
  (1 MiB on the host), each run one vectored request. It runs on a commit, when `dirty_limit` (half the cache) blocks are
  dirty, and when a page is needed and every page is dirty. Apart from the
  subsets below (a trickle, `fsync`, a barrier), nothing else ever writes,
  which is what makes the phase order hold for every byte on disk.
- **Trickle** (`cache/trickle.rs`): once a quarter of the dirty limit is
  dirty, each file write ends by writing back up to 1 MiB (at most four
  requests) of early-safe blocks for every 512 KiB newly dirtied since the
  last trickle, at most four such batches per write, lowest block first: on
  a plain volume the *Fresh* phase (blocks allocated since their last
  writeback: data, and new indirect and directory blocks), on a journaled
  one file data, new or overwritten (which its writeback sends home ahead of
  every transaction anyway). It runs at the end of the write
  (`Ext2::write_data`), not inside the cache's `write`: in the middle of an
  operation a new block may still hold the zeros it was allocated with. A
  fresh pointer block written early may name a fresh block not on the disk
  yet, but nothing can make it reachable first: the cache never drops a
  dirty block, a full writeback writes every fresh block before any other
  phase, and a subset writeback adds the fresh blocks of every inode it
  writes (below). A streaming writer therefore does not meet the dirty limit
  (one write larger than about three quarters of it still does), and the 5 s
  commit finds about a quarter of it in new blocks. Without the trickle, `pkgd`
  unpacking a package would meet the limit once per half a cache and write
  4096 blocks (16 MiB, 70 to 90 requests on a 1 GiB guest) inside one append:
  about 0.11 s of the volume's gate held on an NVMe host (0.6 s with the image
  on a SATA disk), with logd, the greeter and busybox waiting behind it. Nothing is trickled
  while a piecewise snapshot is pending (its pieces write the versions it
  saw), nor ever on a provider disk, whose writers leave the writeback to
  the deferred commit (below); a failed request keeps its blocks dirty and
  is reported by the next commit, without failing the write that started
  it, and no trickle runs again until a writeback of all it may take
  succeeds. On a plain
  volume, data overwritten in place and the volume's own metadata (bitmaps,
  inode tables, superblock) are not trickled: a writer of those still meets
  the dirty limit. A block still filling when it is trickled (a file's last
  data block, an indirect table) is no longer fresh, so its later changes
  land after the inode's new size, as after any writeback of a streaming
  writer (the 5 s commit); see "What an interrupted writeback can leave".
  The image build and the installer (`build_support/os_image.rs`) turn
  trickling off: nothing waits on them, and they write each block once.
- **Commit** (`commit.rs`): writeback, then the deferred frees go back to their
  bitmaps, a second writeback, and a device flush.

### The writeback phases (`cache/roles.rs`)

1. **Fresh** blocks: allocated since they were last written back. Nothing
   durable points at them yet, so this is always safe, and it guarantees no
   pointer reaches the disk ahead of the bytes it points to: a crash can never
   show a file the previous owner's bytes (the reason the direct driver zeroes
   every new block before linking it).
2. **Alloc**: the group descriptor table and the block and inode bitmaps, so a
   block or inode is marked used before anything durable references it.
3. **Inodes**: the inode tables, so a directory entry never lands ahead of the
   inode it names.
4. **Content**: everything else: data overwritten in place, and directory and
   indirect blocks that were already linked.
5. **Super**: the superblock (free counters, `s_state`) last.

Frees need the opposite order (the pointer must be gone from the disk before
the bitmap bit clears), so they are **deferred to the commit**: `free_block` and
`free_inode` only record the number; the commit applies them after the first
writeback has made every detach durable. This also keeps a freed block from
being reused, and written with another file's bytes, while a durable pointer
still names it. Freed space counts as free in `statfs` immediately, and an
allocation that finds the volume full commits and retries once; more than 16 K
pending frees force a commit.

### Barriers

A few operations promise an order the phases cannot give, because it is
between two blocks of the same kind or puts a directory block ahead of an
inode. They call `Ext2::barrier` (a writeback) between their steps, which keeps
the direct driver's promise exactly:

| Operation | Barrier | Promise kept |
|---|---|---|
| rename of a file (`rename_file.rs`, confd's #407 commit) | after the new name; after the old name goes, before the link count drops | a crash shows the old or the new name (or both, link count 2), never neither, never two names on one link |
| rename of a directory (`rename.rs`) | the directory's count is raised first; after the new entry, before `..` moves; after `..` moves, before the old entry and the old parent's count go; after the old entry, before the extra count drops | the directory is reachable under one name at least, and no count is ever below its entries |
| `mkdir` (`links.rs`) | after the parent's raised count, before the new entry | the parent's count covers the child's `..` whenever the child is reachable |
| `link` (`links.rs`) | after the raised link count, before the new entry; **not for an inode no writeback has written since it was allocated** (below) | a crash leaves the count too high (a leak), never below the names, for every inode that is on the disk |
| `unlink`, `rmdir` (`links.rs`, `rmdir.rs`) | after the entry goes, before the count drops or the inode is freed | same: a leak at worst, never an inode freed under a live name |
| deleting a parked orphan (`orphans.rs`) | after the blocks, inode and bitmaps, before the name goes (its frees are not deferred: that order *is* the design) | the next mount's reclaim can always finish the delete, with no leak |
| truncate to a size inside a block (`truncate.rs`) | after zeroing the cut tail, before the new size | a later grow never shows the bytes that were cut |

A file made a moment ago needs no barrier for its second name. The cache keeps the
set of regular-file inodes allocated and not written back since (`cache/fresh.rs`):
the disk's slot for such an inode is dead or never used (no link count: an `unlink`
leaves links 0 and a deletion time, and a failed `create` or `mkdir` writes its inode
dead before it frees the number, `Ext2::abandon_inode`, so no commit puts a
live-looking inode in a free slot), nothing durable names it, and a second
name leaves it where its first one already was. Every path that writes an inode-table block removes
the inodes in it first (a full writeback, a piece of a piecewise commit, a
slot patched for an `fsync` or a barrier, its own or a neighbour's), a piecewise commit's snapshot forgets all of them (its
pieces write an older version of blocks at times of their own), and a journaled
volume keeps none. Without this, WebKit's blob storage, which creates a body's file
and links it a moment later, paid a writeback of the file's data and a device flush
under the volume lock for every body (issue #864: 69 links of 20 ms or more, 7 s in
all and one of 1.1 s, in one five-site page load on virtio, where the flush is free;
`FS:SLOW op=link`). `cargo test -p ext2fs link_fresh` holds the line: a
fresh link writes nothing, every other file still pays the barrier, and over every
cut of the disk an inode that is on it never has fewer links than names, with fresh
links made around durable ones and between the pieces of a commit.

Uncached, `barrier` does nothing. A barrier inside an operation scope
(`Ext2::op_scope`, taken by `rename`, the orphan delete and truncate) writes
only the blocks and inodes that operation changed since the scope began or
its last barrier, plus what they depend on (below), not everything other
programs left dirty: a whole writeback per barrier, held under the VFS lock,
would stall every file call behind a rename for as long as writing someone's
unsynced data took.

### Writing a subset (`cache/targeted.rs`)

`fsync` of one file (`Ext2::sync_file`) and a narrow barrier write a subset of
the dirty blocks. The order of the phases must still hold for every byte that
reaches the disk, so the subset is widened by its dependencies:

- **Group descriptors and bitmaps** (a few blocks), always: a block or inode is
  marked used before anything durable references it. Early is a leak at worst.
- **Fresh blocks of every inode that is written.** A pointer must not reach the
  disk ahead of the bytes it points to. Each cached block records the inode
  whose operation wrote it (`Ext2::owner_scope` in `write_data` and
  `truncate_inode`); a fresh block with no known owner (a directory's) is
  always included. This is what keeps a renamed, never-synced temp file from
  showing the previous owner's bytes after a crash.
- **An inode is written alone.** An inode table block holds many inodes, so
  the block written is the disk's copy with only the wanted inodes' entries
  taken from the cache (one read and one write); the neighbours' newer
  inodes, and the pointers in them, stay in the cache with their data. The
  cached block stays dirty until a full writeback.
- **New inodes go along, without their data.** The directory blocks written
  (all unowned dirty ones for `fsync`, the touched ones for a barrier) can name
  files other operations made a moment ago. Every inode the disk has none of
  yet is therefore written first, in a state that stands alone: a regular file
  is empty there until its own data is written, and no new inode has its
  extended attributes there yet (`cache/fresh.rs`). Without
  this, a machine switched off within 5 s of making a file could come back to a
  name whose inode was never written, which nothing could open, write or
  replace until the image was rebuilt (`logd` and `pkgd` then kept nothing in
  `/logs`). A link to a file that went along pays its barrier again, as its
  count is on the disk: one made right after the file still does not. A slot that is alive on the disk is never replaced this way.
  `cargo test -p ext2fs new_names` cuts the power after every call.
- Not the superblock and not the frees: counters that disagree with the
  bitmaps are a state `repair` handles, and frees stay deferred to the commit.

`fsync` of a file is its dirty data and indirect blocks, its inode, and the
dirty directory blocks and other content blocks no operation claimed (so a
new name is usually durable with the file), then one device flush. It does
not mark the volume clean: only `sync`/unmount do, so the next write does not
pay for a new dirty marker. It does **not** make the file's *name* durable
when a directory grew a block or a parent's inode changed; `fsync` the
directory (a full commit in the kernel) for that, as on Linux ext2. A
journaled or uncached volume commits as a whole.

## Durability points

| Event | What happens |
|---|---|
| `fsync` of a regular file | `Ext2::sync_file_written` under the volume's gate (that file's blocks and inode and their dependencies), then the device flush with the gate released (on a USB stick the flush is most of an `fsync`; issue #940; `FS:FSYNC write_us=.. flush_us=..` reports one of 20 ms or more); a volume with a journal or no cache commits and flushes as a whole under the gate instead, and a read-only one flushes nothing; the volume stays flagged dirty |
| `fsync` of a directory, `syncfs`, `sync`, `Vfs::sync_all` | `Ext2::flush`: commit, then the clean marker (written back and flushed last) |
| orderly power-off / reboot | `power` (syscall 21) -> `fs::sync_all` -> the same `Ext2::flush` on every mount |
| every 5 s | `fs::flusher::service` (kernel task loop): commit every mount, volume stays flagged dirty; skipped (retried in 0.1 s) while the VFS is busy. A volume on a provider disk (a USB stick) is skipped: see below |
| 5 s after a provider volume first needed a writeback | the next user task to return from a syscall commits it (`fs::flusher::deferred_service`, `fs/ext2/deferred.rs`, issue #940): no mount table held; never the kernel task or a provider; an interactive task only 5 s later still |
| memory pressure | the flusher, with fewer than 1/16 of frames free: commit, then every clean page is given back (a provider volume only gives its clean pages back) |
| a quarter of the dirty limit dirty | a bounded trickle at the end of a file write: fresh blocks on a plain volume, file data on a journaled one (see "Trickle" above) |
| dirty limit / cache full | a writeback inside the operation that needed room |
| unmount (`Ext2` dropped) | commit, `s_state` untouched |

### Volumes on a provider disk

A volume on a disk served from user space (`/home` on the boot stick, served
by `usbd`) is cached like any other (`Ext2::open_deferred`). The flusher runs on the kernel task and the kernel
task must never wait for `usbd`, which is why the commit is
handed to user tasks (below). Mounted uncached instead, every write held the volume's
gate for a round trip to the stick per block (data, inode, bitmaps, directory,
counters), so every reader and writer of `/home` waited for the stick: on a
real PC LazyWeb's cache writes froze its network process, and so the page,
for 0.5 to 2.7 s at a time (issue #940).

Only *who* commits differs from other volumes. The kernel task never does: the flusher skips
the writeback (it still gives clean pages back under pressure, which needs no
I/O) and pushes no mapped page into such a volume, which past the dirty limit
or on a cache miss would wait for the provider. Every hold of the volume's
gate ends by scheduling a commit 5 s after the volume first needed one (no
I/O: the hold may sit inside a mount table that every other volume's callers
need). Once it is due, the next user task to return from a syscall writes the
mapped pages, then commits it: at that point it holds no mount table and has a
shallow stack, and it takes the volume's gate only if it is free. While it
commits, a path syscall that meets the gate still waits for it holding its
mount table, so the commit's length matters: `FS:DEFERRED device=.. blocks=..
us=..` reports each one. Syscalls are made all the time, so the 5 s
bound holds whether or not anyone reads `/home`. Never the kernel task, never
a task that serves a provider disk (`usbd` waiting on its own disk), never one
that may not park; an interactive or realtime task (the compositor, a shell's
UI) only once the commit is a further 5 s late, so frames do not pay for it
while anything else runs. Pulling the stick out loses what a crash loses: the
last few seconds, in the commit's crash-safe order. Once the disk is dead
(`is_writable` turned false) the volume refuses every change, as it did
uncached, instead of caching and losing it; reads still answer from the cache.

**A commit in pieces.** One commit of 685 blocks held the gate for 1.37 s, so
the commit is written in pieces (`Ext2::writeback_piece`, `commit_piece.rs`,
`cache/piecewise.rs`): each call to `writeback_deferred` holds the gate for at
most 25 ms or 32 requests (`PIECE_NS`, `PIECE_REQUESTS`) and lets go, and the
commit stays due, so the next qualifying syscall's end continues it. The
gate hands off to its waiting tasks on release (`YieldMutex::named_fair`,
`task/yieldlock.rs`), so a reader waits for at most the piece in progress.
The first stage *snapshots* the dirty set and notes the pending frees, then
writes the snapshot in phase order; the second applies the noted frees (their
detaches are in the snapshot) and snapshots and writes again, as the plain
commit's two writebacks do (no frees noted: no second stage). A block that
operations change between pieces keeps the snapshot's version aside (a
*shadow*) for its piece, and stays dirty with the new one for the next commit;
otherwise a new inode block could reach the disk ahead of the data block it
names. The disk thus receives a prefix of one consistent image in the phase
order, whatever runs between the pieces (`cargo test -p ext2fs piecewise`
judges every prefix of the writes with operations between every two requests;
the kernel tests are `bcache_deferred_commit_in_pieces` and
`bcache_soak_deferred_pieces`). A block written by someone else meanwhile
(`fsync`, a full commit, `sync`) leaves the snapshot, and a full commit ends
the piecewise one. The device's cache flush follows the last piece, outside
the gate. `FS:DEFERRED` is printed per piece (`more=true` while it goes on).
A journaled or uncached volume commits whole (one long gate hold; `/home` on a stick is not journaled by default). The gate's `try_lock` (the next piece) also yields to waiters.

## Crash semantics

(A volume with a journal, [`journal.md`](journal.md), skips all of this: its
commits are atomic transactions replayed at mount. The rest of this section is
the semantics of a volume without one.)

ext2 has no journal here, so this is what a power cut can leave, and what the
repair after it does ([below](#recovery-what-is-repaired-and-how)). The
volume's `s_state` is marked dirty, durably, before the first change of a
session reaches the cache ("dirty first"), and is only marked clean
by a sync after everything is on disk ("clean last"); so any image a crash
leaves between two syncs mounts as *not cleanly unmounted*, and is logged.

- **Loss window.** Changes since the last commit are lost: at most about 5 s
  of work (the flusher), less for an overwriting writer (the dirty limit;
  a streaming writer trickles its new blocks instead, and its metadata waits
  for the 5 s commit). An uncached mount writes synchronously and loses at
  most the operation in flight. A completed `fsync`/`sync` loses nothing.
- **What an interrupted writeback can leave** (the phases bound it): leaked
  blocks and inodes (marked used, unreachable); free counters in the group
  descriptors and superblock that disagree with the bitmaps; link counts and
  `i_blocks` out of step; a directory size that disagrees with its blocks; a
  directory entry naming an inode whose initialisation did not land (it reads
  as an unsupported type; only within one writeback, when a directory's inode
  lands with a new block ahead of an inode in a later table block), or whose deletion landed ahead of the entry's
  removal (no links, a deletion time); a renamed file under both names (link
  count two, exactly as on an uncached mount); a moved directory under both
  names, or under its new name with `..` still naming the old parent; a
  file whose size covers unsynced data that did not land (zeros, or a hole
  whose blocks leaked), when a block of it was written back while it was
  still filling.
- **What it cannot leave**: a block or inode that is reachable and marked free,
  a block claimed by two inodes, a garbled directory block, or a file showing
  bytes that belonged to another file (or to a deleted one), a renamed file or
  moved directory under neither name, or a parked orphan the next mount
  cannot finish deleting. The host test
  `every_crash_point_keeps_the_documented_semantics` rebuilds the disk from
  every prefix of the cache's writes and checks exactly this list against the
  independent checker (its rename and orphan siblings check the last two);
  reordering any phase, turning off the deferred frees or dropping a barrier
  makes one of them fail.
- **Torn blocks.** Like the direct driver, the argument assumes a block write
  is atomic; a torn 4 KiB block (sector-level atomicity only) is outside it.
- **Within a phase** the order is by block number, not by time: two
  independent changes of the same kind (say, entries in two directories by
  two `create`s) can land in either order. Where an operation needs an order
  it uses a barrier (above).

Compared with the uncached (direct) driver, a crash loses more work (the
window) and can show the inconsistencies above for changes that were in flight
together; the direct driver's per-operation orderings ("zero, then link",
"detach, then free", the rename and orphan orders) are kept by the phases, the
deferred frees and the barriers rather than by synchronous writes. Nothing
changes for a cleanly stopped system.

### Recovery: what is repaired, and how

`Ext2::repair` (`libs/ext2fs/src/repair/`) repairs exactly the list above and
refuses the "cannot leave" list. The image build runs it from
`Ext2::recover` when an in-place update finds the OS volume unclean and the
independent checker finds problems; the volume is certified (and marked clean
by the closing flush) only if the checker then passes. It is `no_std` and
works through the driver's own cache, so the kernel can reuse it at mount.
The rules, the ones `e2fsck -p` follows where they apply:

| Found | Repair | Why |
|---|---|---|
| An entry naming an allocated inode that is dead: an unsupported type (its initialisation never landed), or no links or a deletion time (a delete whose name removal did not land) | the entry is removed, then the inode freed | the create or delete was in flight; finishing the delete or undoing the create loses only work inside the loss window |
| An entry naming a *free* inode | refused | not a crash shape (alloc lands before the inode, frees after the detach) |
| A directory under two names (a rename cut short) | the name its `..` agrees with stays, the other goes | a directory has one parent; the rename's own promise ("at least one name") holds |
| A directory with one name and a `..` naming another directory | `..` follows the name | a rename whose `..` update did not land |
| An unreachable inode that is dead, an empty file, or a directory with only `.` and `..` | freed | nothing in it to save |
| An unreachable inode with data (a file whose name did not land, a directory subtree) | linked as `/lost+found/#<ino>` (a subtree by its top directory only, its `..` repointed) | fsck's rule: the name was lost, the data need not be |
| A block marked used that nothing reaches | freed | a leak: deferred frees, or an allocation whose pointer did not land |
| A link count different from the entries naming the inode | set to the entries, in both directions | fsck's rule: a count above the entries leaks the inode at its last unlink, one below frees it while still named |
| `i_blocks`, a directory `i_size`, group free/directory counts, superblock free counts | recomputed from the blocks owned and the bitmaps | pure bookkeeping |
| A reachable block or inode marked free, a block claimed twice or by metadata, an out-of-range pointer, a garbled directory record, a directory with a hole, a bad `.`, a reserved inode owning blocks, unknown compatible features or an extended-attribute block | refused, nothing written | not a crash shape; left for a real fsck (`LAZYOS_RESET_OS=1` for the OS image) |

It runs in rounds, each from a fresh scan, with a barrier between them:
entry fixes, then the `/lost+found` links, then the frees and counts. Nothing
is freed while an entry still needs fixing, so a power cut during the repair
leaves a volume the next repair accepts. Every repair is reported
(`RepairReport`: a count and the first 16 inode or block numbers of each
kind); its `Display` is the one-line summary the build prints as
`cargo:warning=... re-certified it after repairing ...`.

Host tests (`libs/ext2fs/src/tests/`): `repair.rs` builds each class by hand (repaired, checker
clean, every reachable file's bytes unchanged by inode number) and each
refused class (refused, nothing written, volume stays flagged);
`repair_crash.rs` cuts random workloads and every write of a rename
sequence through the cache (unflushed dirty blocks lost), recovers, and also
cuts the repair's own writes and recovers again; the fuzz entry point runs
the repair on corrupted images (never panics or loops) and on every finished
model volume (nothing to do, nothing written).

## Errors

A writeback request that fails stops the writeback on the spot (no later phase
may land ahead of it); every block it did not write stays dirty and is retried
by the next commit. Nothing is dropped. The failure marks the volume errored:

- the operation that triggered the writeback gets `EIO`-class `Invalid`
  (`Ext2Error::Io`); a write that already landed bytes reports the short count,
  and the next write meets the error;
- the next `fsync`/`sync` reports it, once, even if its own retry succeeded
  (the periodic flusher does not consume it, it logs `ext2: <dev>: writeback
  failed`);
- `s_state` written by the next clean stop carries `STATE_ERROR`, so the next
  mount logs `has recorded filesystem errors`.

With a dead disk, writers start failing once the dirty limit is reached; reads
of what they wrote keep working from the cache.

## Numbers

| Measure | Before | After |
|---|---|---|
| first-boot provisioning, sum of `pkgd` install ticks | 13 960 ticks (139.6 s) | 357-614 ticks (3.6-6.1 s, four runs on a loaded host) |
| QEMU start to `PKGD:PROVISION:DONE` | 146.8 s | 4.1-14.2 s |
| virtio requests by then (reads / writes) | 79 705 / 52 044 | ~520 / ~810 |
| bytes read / written | 311 MiB / 203 MiB | 27 MiB / 34 MiB |
| host bench, 30 MB tree: reads / writes | 66 182 / 49 570 | 58 / 759 |
| host bench: write requests per allocated block | 6.05 | 0.09 |
| host image build (`LAZYOS_RESET_OS=1`, desktop) | ~3 s | ~3 s |

## Tests

- Host (`cargo test -p ext2fs`, sources in `libs/ext2fs/src/tests/`): `cache_ops.rs` (cached images
  byte-identical to direct ones with deferred frees, over tiny and roomy
  caches and random flush points; read-your-writes; a refused writeback
  reported and retried; a dead disk failing the writer; frees; read-ahead;
  shrink), `cache_crash.rs` (the crash semantics above at every prefix
  of the cache's writes, renames never losing a file or directory, a parked
  delete always resumable; each fails if its phase, deferral or barrier is
  taken away), the fuzz model
  mode through an 8-block cache when bit 2 of its first byte is set, and the
  benchmark (`bench.rs`). `FUZZ_CASES=<n>` scales the seeded ones.
- Host (`narrow.rs`): `fsync` of a file writes a fraction of what is
  dirty and the synced bytes are on the disk; a neighbour in the same inode
  table block never shows stale bytes; a crash at every write over a random
  workload with `sync_file` calls mixed in (the synced file is on the disk at
  every call, the crash semantics hold at every prefix); a rename beside a
  large unsynced file is narrow and still never loses the file or directory;
  a renamed, never-synced file never shows the bytes of the file that owned
  its blocks (fails if the fresh-block dependency is removed).
- Kernel (`ext2_suite::block_cache`, `bcache_*`): a node's
  `fsync` and a rename leave other files dirty and the volume flagged dirty, a
  700-round soak of file syncs beside writers with a power-cut copy checked
  every 50 rounds, and `bcache_virtio_fsync_beside_dirty_data`, which prints
  the requests and time of a file `fsync`, a rename and a whole flush beside
  3 MiB of dirty data on the real driver.
- Kernel (`ext2_suite::block_cache`, `bcache_*`): read-your-writes and fsync
  durability, write errors reaching sync and `s_state`, a dead disk, a 4-page
  cache, periodic writeback, the power-off sync, `confd`'s commit under a power
  cut at every write request (the cache's blocks lost with it), frames returned under pressure
  and at unmount, virtio scatter/gather across request boundaries, a cached
  volume on the scratch virtio disk; soaks: a million block operations through
  eight pages, 300 remount cycles with the frame count back to baseline.
- Timing: `tools/screenshot/examples/provision_time.json` boots a fresh desktop
  image to `PKGD:PROVISION:DONE`; the `block:` lines give the request counts.
