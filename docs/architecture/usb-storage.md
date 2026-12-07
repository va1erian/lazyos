# USB storage: `/home` on the stick, and FAT sticks at `/media`

**What it is.** A USB mass-storage device (a stick) is served to the kernel
as a block device by the user-space USB driver, `usbd`, and the configured
home volume on it is mounted at `/home` after boot. Any other stick is
**automounted**: while someone is logged in, `mountd` starts a `fatfuse` for
it, which mounts its FAT volume (FAT12/16/32, long names, read-write) at
`/media/<label>` (see "Removable volumes" below). Block drivers live in the
kernel and USB lives in user space ([driver-plan.md](../driver-plan.md)
D1/D2), so the stick reaches the filesystem through a new seam: a
**user-space block provider** (syscall 33). The goal is the real-PC plan's
persistent home on the boot stick ([real-pc-boot-plan.md](../real-pc-boot-plan.md)).

**Key files**

| Path | Role |
|---|---|
| `libs/usbmsc/` | Bulk-Only Transport (CBW/CSW, reset recovery), SCSI commands and sense, its own interface detection (SuperSpeed burst; fuzzed, unused by `usbd`, which binds through `libs/usbhid`'s descriptors), `Disk` (bring-up, read, write, flush); host-tested and fuzzed (`mscdesc`, `mscreply`, `mscsession`) |
| `libs/xhci/` | Plus the bulk Normal TRB (`trb::bulk`, at most 64 KiB) |
| `user/src/bin/usbd/msc.rs` | The mass-storage class (`class.rs` binds it): bulk pipes, disk bring-up, registration, serving the kernel's requests, idle flush, removal |
| `user/src/bin/usbd/msc_link.rs` | The `usbmsc` transport (`Link`): bulk transfers through the controller's bulk window, control requests, controller-side endpoint recovery |
| `kernel/src/block/provider.rs`, `provider/` | `UserDisk` (a `BlockDevice` served from user space), the request slot, timeouts and death; `sys.rs` is syscall 33 |
| `kernel/src/block/provider/lifecycle.rs`, `rawsys.rs` | Slot reuse and generations; the raw claim a filesystem daemon takes on a disk, and its syscall ops (6-11) |
| `libs/fatvol/` | A FAT volume as a `fused::daemon::FuseFs`: `rust-fatfs` over a sector cache, boot-sector validation, MBR/GPT discovery; host-tested and fuzzed |
| `user/src/bin/fatfuse.rs` | The daemon: claims a disk, finds the volume, mounts `/media/<label>`, serves it |
| `user/src/bin/mountd/volumes.rs`, `libs/mounttable/src/volumes.rs` | The automount: which disks get a daemon, as whom, and when one is stopped |
| `user/src/bin/mountd/removable.rs`, `user/src/bin/eject.rs` | `Eject` and `Volumes` of `os.lazy.mount.v1`, and the `eject` command |
| `kernel/src/fs/fuse/supervise.rs`, `kernel/src/task/holders.rs` | The supervisor's ops of syscall 35 (`LIST`, `STOP`, `HOLDERS`): ask a media provider to finish, and who keeps it busy |
| `libs/fatvol/src/io/order.rs` | The order an operation's sectors reach the stick in |
| `xui-app/src/bin/removable.rs`, `xui-app/src/removable/` | The Removable Drives tray applet and its host-tested model |
| `kernel/src/task/relax.rs` | `YieldMutex`: locks that may be held across a park |
| `kernel/src/fs/late.rs` | The late `/home` mount (`SETTLE`) |
| `user/src/bin/init/home.rs` | `init`'s bounded wait for the home volume |
| `tools/storage/` | The end-to-end harness (two boots, `e2fsck`) |

## How a block reaches the stick

1. `init` starts `usbd` as `_usb` with `CAP_DEV_CLAIM | CAP_INPUT_SOURCE |
   CAP_BLOCK_PROVIDER`. Every device is enumerated the same way, on a root
   port or below a hub ([usb.md](usb.md)); `class.rs` hands each mass-storage
   interface (class 08) to `msc.rs`. A SCSI Bulk-Only one (subclass 06,
   protocol 50) with a bulk IN and a bulk OUT endpoint has both opened as
   pipes (`Device::open_pipe`: max packet 512 or 1024, `bMaxBurst` from the
   SuperSpeed companion); any other is reported (`USBD:MSC:SKIP`). It can
   share a composite device with HID interfaces.
2. After the device's one Configure Endpoint the stick is brought up: INQUIRY (a direct
   access device), TEST UNIT READY until ready (bounded: 100 tries 100 ms
   apart, UNIT ATTENTION retried, NOT READY waited for, no medium final),
   READ CAPACITY(10), and (16) above 2 TiB, MODE SENSE(6) for write
   protection. LUN 0 only. Only 512-byte blocks are served
   (`USBD:MSC:SKIP` otherwise).
3. `usbd` registers the disk (`REGISTER`: sectors, writable); the kernel adds
   it to the block registry as `usb<n>` (`USBD:MSC:DISK`). After its first
   scan of every controller `usbd` reports `SCANNED`.
4. A filesystem's `read_sectors` becomes a request in the disk's single slot
   (a write's data is copied into the kernel's 64 KiB bounce buffer first;
   bigger transfers are split). `usbd`'s loop (`Controller::serve_storage`;
   when idle it waits up to a tick on a stick's queue instead of napping)
   takes it with `NEXT` (a write's
   data is copied out to it), runs READ(10/16), WRITE(10/16) or SYNCHRONIZE
   CACHE through `usbmsc`, and answers with `COMPLETE`. A read's data is
   copied into the bounce buffer only when its length is exactly the
   request's, and into the requester's buffer only after the tag is checked.
5. Every transfer is one Normal TRB from a 64 KiB window that never crosses
   a 64 KiB boundary, in a 128 KiB DMA region each controller allocates once
   and its sticks share (they are served one transfer at a time; the claim
   allows 16 DMA buffers). It is waited for synchronously; other endpoints'
   events stay queued for the dispatcher. A stall or failure halts the
   endpoint; `usbd` recovers it in the controller (`Device::recover`: Reset
   or Stop Endpoint, Set TR Dequeue Pointer past the abandoned TRB, its
   events dropped) and `usbmsc` on the device (CLEAR_FEATURE(HALT), CSW
   retried once, then Bulk-Only reset recovery).

### The driver's timeouts

A flash stick does not answer at a steady pace: a write (and especially its
status) can sit for seconds while the controller inside the stick erases and
moves blocks. The first real-PC run (a SanDisk 0781:5591 on an Intel 9d2f,
issue #704) lost `/home` minutes after boot: with a 5 s wait per transfer,
a slow write was abandoned and reset, retried up to four times, and the
kernel's then 10 s request deadline fired twice. Now (`msc_link.rs`):

| What | Limit | Why |
|---|---|---|
| One bulk transfer while serving a request | 30 s (`SERVE_TRANSFER_TICKS`) | Linux's SCSI command timeout |
| One kernel request, retries and recovery included | 45 s (`REQUEST_BUDGET_TICKS`) | below the kernel's 60 s `TAKEN_TICKS`, so the driver answers (with an error if it must) before the kernel gives up |
| One bulk transfer during bring-up | 5 s | a stick that never answers INQUIRY must not stall the other devices |

| An idle flush (SYNCHRONIZE CACHE after a write and a quiet second), recovery included | 8 s (`IDLE_FLUSH_TICKS`) | a request queued meanwhile must be taken within the kernel's 10 s |

Once the budget is spent every further transfer of the request fails at
once, and so do the Bulk-Only reset recovery's control requests: the
request ends as an I/O error (not a dead stick) and the recovery runs before
the next request (`reset_pending`), where only a failure with time left
marks the stick dead. While `usbd` waits on a stick its
HID devices are not served, so a stalled write pauses the USB mouse too.

Evidence for the next real-hardware run: `USBD:MSC:XFER port=<p> in|out
len=<n> result=timeout|stall|budget|<completion code> waited_ms=<ms>
epstate=<xHCI endpoint state> epdq=<dequeue pointer> usbcmd=.. usbsts=..`
for every transfer that did not complete (read before recovery changes
anything), then `USBD:MSC:REQ id=usb<n> op=read|write|flush lba=<n>
bytes=<n> ms=<ms> result=<..> stalls=<n> resets=<n>` for every request that
failed or took over 2 s. `USBD:MSC:FAIL ... next errno 3` now says what it
means: the kernel declared the disk dead, and its own log says why.

```
  ext2 / VFS ──read_sectors──▶ UserDisk (kernel, usb<n>)
                                  │ request slot + 64 KiB bounce buffer
              park in 10-tick ◀───┤
              slices, liveness    │ NEXT ▲      │ COMPLETE
                                  ▼      │      ▼
                              usbd: msc ── usbmsc (BOT/SCSI) ── xHCI bulk
```

## Syscall 33

| Op | Who | Arguments | Result |
|---|---|---|---|
| 0 `REGISTER` | provider | `info -> [sectors, 512, flags (bit 0 writable), 0]` | the disk's **handle**: its slot (`usb<n>`) in the low byte, its generation above |
| 1 `NEXT` | provider | `handle, req, data, cap \| deadline << 32` | `1` and `req = [tag, op, lba, bytes]`, or `0` after waiting until `deadline` (at most 1 s ahead) |
| 2 `COMPLETE` | provider | `handle, tag, status (0 ok, 1 io, 2 read-only, 3 gone), data` | `0` |
| 3 `REMOVE` | provider | `handle` | `0`; the disk dies |
| 4 `SETTLE` | `CAP_SYS_ADMIN` | - | `0` none pending, `1` mounted now, `2` waiting, `3` mounted earlier, `4` absent |
| 5 `SCANNED` | provider | - | `0` |
| 6 `DISKS` | FS provider | `buf, cap` | how many live disks; `{id, generation, sectors, flags (1 writable, 2 claimed)}` each |
| 7 `CLAIM` | FS provider | `id, generation` | `0`; `ESTALE` if the slot holds another disk, `EBUSY` if claimed |
| 8 `RELEASE` | FS provider | `id` | `0` |
| 9 `READ` | claimant | `id, lba, buf, bytes` | `bytes` (whole sectors, at most 64 KiB) |
| 10 `WRITE` | claimant | `id, lba, buf, bytes` | `bytes` |
| 11 `FLUSH` | claimant | `id` | `0` |

A provider is a task holding `CAP_BLOCK_PROVIDER` **and** running as a uid in
`usbpolicy::BLOCK_PROVIDER_UIDS` (only `_usb`); a disk answers only the task
that registered it. Errors: `EPERM`, `ESRCH` (not the owner, or dead),
`EINVAL`, `ESTALE` (no such request in flight), `EFAULT`, `EBUSY` (eight
disks at once). A handle whose disk has died and whose slot was given to
another disk is `ESRCH` on every op, even for the same task: `usbd` registers
the next stick before it has noticed the old one is gone, and must not serve
the new one through the old handle.

Ops 6-11 are the filesystem daemons': `CAP_FS_PROVIDER` and a uid in
`mounttable::FS_PROVIDER_UIDS` (`_mountd`, which every daemon `mountd` starts
inherits, and root). `DISKS` is open to that class (`mountd` decides what to
start from it); `CLAIM` and everything after it also need the caller to have
been **started from `/system/bin/fatfuse`** (`spawnv` records the program
path; `ftpfuse` and `smbfuse` hold the same capability and uid and parse
hostile network input, so the program is what keeps them off the disks).
A claim is refused on a disk the kernel mounted a volume through (the late
`/home` mount marks it `in_use`: it is also listed as claimed). Ops answer
`ENODEV` for a medium that is gone.

## Death, timeouts and removal

Nothing the provider does can hang or crash the kernel:

- The requester parks on the disk in **10-tick slices** and checks at each
  wake that the provider task is alive. The provider must **take** a queued
  request within **10 s** (`QUEUE_TICKS`: a provider that does not even look
  is stuck) and **finish** one it took within **60 s** (`TAKEN_TICKS`). The
  second deadline is long on purpose: a real stick can stall a write for
  seconds while its flash reorganises (Linux gives a SCSI command 30 s), and
  the first real-PC run lost `/home` to a 10 s limit (issue #704). `usbd`
  bounds its own work on a request below that (45 s, see "The driver's
  timeouts"). Each timeout prints `block: usb<n>: <op> lba <n> (<bytes>
  bytes) timed out untaken|in the provider after <s> s`; a timed-out
  request is abandoned (a late `COMPLETE` is `ESTALE`). **Two timeouts in a
  row**, the provider's death (`ipc::teardown_task`), a `GONE` status or a
  `REMOVE` mark the disk **dead**: every pending and future request fails at
  once with `Io`, and `is_writable` turns false.
- `/home` on the stick goes through the ext2 write-back cache; a user task
  at a syscall's end, never the kernel task or `usbd`, commits it every 5 s
  ([block-cache.md](block-cache.md#volumes-on-a-provider-disk), issue #940).
  Uncached, every write held the volume for a round trip per block. A dead
  stick's volume refuses changes.
- A mount on a dead disk stays mounted and fails its I/O: the session sees
  errors under `/home`, never a hang. Unplugging the stick makes `usbd`
  `REMOVE` the disk (`USBD:MSC:GONE`); a re-plugged stick is a new `usb<n>`
  and is not remounted automatically.
- The filesystem locks a requester holds while it waits (both mount tables,
  each ext2 volume) are `task::relax::YieldMutex`es: a contender parks for
  200 µs at a time (`relax::PARK_NS`), instead of spinning with interrupts
  off while the holder waits for `usbd`. It parks rather than yields because
  classes are strict: a contender that only yielded stayed the best pick
  whenever it outranked the holder, which then never ran to release the lock
  (the `xuid` boot hang, issue #609). The provider's own syscall path never
  takes them. A context that holds the task table cannot park and its request
  fails; so does one with less than 14 KiB of kernel stack left
  (`relax::can_block`), since parking puts the scheduler's frames on top of
  ext2's. Kernel stacks went from 32 to 48 KiB for this: a file created on
  the stick parks about 24 KiB deep, and the first end-to-end run overflowed.
- **A provider never waits for the VFS.** A requester holds its mount table
  (the native one, or the Linux ABI one for a BusyBox shell) while it waits
  for the provider, and a native mutation takes both tables
  (`fs::coherence`). So a native fs call from `usbd` while a `/home` request
  waits (its `usb.dump` for `dbgd`, written every 2 s while the bus is
  busy) blocked until the request's 10 s untaken deadline, twice, and the
  disk died. That was the real cause of issue #704: the box ran a `dbgd`
  build. Now a task that serves a live disk gets `EAGAIN` from the native
  fs syscalls while either table is held or a filesystem call made through
  one is in flight (`process::fsops`, `fs::any_vfs_locked`, checked with
  interrupts off on one core, so nothing takes a table between the check
  and the call), and `usbd` writes its dump on a later pass. The in-flight
  count matters since a filesystem may opt in to calls without the table
  ([filesystem.md](filesystem.md), "The mount table lock").
  `tools/boot/persist.py` reproduced it every time before the fix.
- **Slots are reused** (`provider/lifecycle.rs`): a dead disk's slot goes to
  the next registration once nothing refers to it: no request in flight, no
  claim, and no partition view or `/home` mount made through the late-mount
  scan (those hold `&'static` references, so a scanned disk keeps its slot
  until reboot, as every disk once did). Each registration bumps the slot's
  **generation**; every operation of a `UserDisk` takes it at its start and
  every request of that operation checks it, so an operation in flight across
  an unplug fails with `Io` instead of reaching the stick plugged in next.
  Tags keep counting across generations, and the read cache is emptied by the
  registration and refused any fill from an earlier one.

## The late `/home` mount

`lazyos.cfg` always names the home volume (`home=LABEL=lazyhome`). When no
kernel-driven disk carries it at boot, `fs::mounts` leaves `/home` a
directory on `/` and records the request in `fs::late`. `init`'s supervision
loop calls `SETTLE` every pass and holds back the rows that use `/home`
(`accountsd`, `logind`, the autostart apps) until the answer is final:

- Until `usbd` reports `SCANNED`, `SETTLE` answers `WAITING` and reads
  nothing: `usbd` is still bringing devices up, one at a time, and a read
  of the first stick while the second runs its TEST UNIT READY loop would
  time out (and two timeouts kill a disk). An end-to-end run lost `/home`
  that way before this rule.
- Then `SETTLE` scans the MBR of each new provider disk (`partition::scan_disk`,
  partitions `usb<n>p<k>`), then looks for the ext2 volume with the
  configured label or UUID on provider disks only, reclaims its orphans and
  mounts it at `/home` in the native and the ABI mount tables with the
  configured flags plus `nosuid` (`fs: mounted usb0p1 at /home (late, ...)`).
- Other sticks stay registered block devices, never mounted.
- `init` stops waiting when the volume is mounted, nothing is pending,
  `usbd` reported its first scan done without it (`ABSENT`), `usbd` is not
  running, or after **60 s** (`INIT:HOME <why>`). Images without `usbd`
  never wait.

## Removable volumes: claims, `fatfuse`, `mountd`

A stock stick is the most hostile input the filesystem layer sees, so its
FAT volume is parsed in user space (docs/usb-hotplug-plan.md, decision 7):

```
  app ── VFS ── /media/<label> (FUSE, syscall 35)
                      │
                  fatfuse ── libs/fatvol (rust-fatfs, sector cache)
                      │ raw claim: READ / WRITE / FLUSH (syscall 33, ops 6-11)
                  UserDisk usb<n> ── usbd ── xHCI bulk
```

- **`mountd`** polls the kernel's disk list (`DISKS`) once a second and, while
  a session exists (it follows `logind`'s events, `user::logins`), starts one
  `fatfuse disk=<id>:<generation> owner=<uid>:<gid>` per plug of an unclaimed
  disk, as the session user. A plug whose daemon exited (no FAT volume, the
  medium pulled) is not tried again until the disk is replugged (a new
  generation); a logout stops every daemon. `mountd` starts after `init`'s
  home settle (`NEEDS_HOME`), so the stick `/home` is on is decided first.
  The rules are `libs/mounttable/src/volumes.rs`, host-tested.
- **`fatfuse`** claims the disk (exclusive, bound to the generation, dropped
  when the task dies), looks for a volume (the whole disk if sector 0 is a
  FAT boot sector, else each MBR or GPT partition in order), validates its
  boot sector (`libs/fatvol/src/bpb.rs`: every figure checked before
  `rust-fatfs` sees it), and registers a FUSE mount at `/media/<label>`
  (`FLAG_MEDIA`; the label made of letters, digits, `-`, `_` and `.`, a
  `-2` suffix when taken). Files are reported as owned by the session user
  (FAT has no owners) with modes 0644/0755, never executable; the mount is
  `nosuid` like every FUSE mount, and read-only when the stick is write
  protected.
- **Writes** are applied to a write-back sector cache and sent to the stick,
  adjacent sectors as one request, before the FUSE request is answered; a
  flush (SYNCHRONIZE CACHE) follows on `fsync`, on a stop and when the volume
  goes idle. When idle for a second the filesystem object is dropped, which
  clears the volume's dirty flag and writes its free-cluster count: a stick
  pulled between requests is a clean volume.
- **Write order** (`libs/fatvol/src/io/order.rs`). FAT has no journal, so the
  order of one operation's writes is what a cut leaves. A file that grows
  writes its bytes first, then the FAT that allocates them, then the
  directory entry that names them; a new directory writes its cluster
  (`.` and `..`) before the entry; one that shrinks (truncate, unlink,
  rmdir, a rename that replaces) writes the entry before the FAT frees the
  clusters; everything else goes lowest sector first. The boot sector, with
  the dirty mark, always goes first. A cut then leaves a file as it was, or
  leaked clusters (`fsck.fat` frees them), never an entry that claims bytes
  that were not written, a directory that is not one, or a freed cluster
  that is still somebody's (`tests/ordering.rs` cuts after every write
  against a checker that reads the image itself, and fails on the old
  ascending order). Two limits: a rename writes its new entry and deletes
  the old by sector number, so a cut can lose the *name* (the data
  survives for `fsck`), never corrupt; and an operation that frees more
  than about 512 MiB of clusters at once overflows the cache's 1 MiB dirty
  limit mid-way, and the FAT then reaches the stick before the entry.
- **Pulling the stick** ends the volume: `usbd` removes the disk, the
  daemon's next request gets `ENODEV` and it exits with `15` (`removed`);
  the kernel fails the mount's calls until its flusher takes it out of the
  mount tables. A new plug is a new generation, usually the same slot, and
  mounts the same way.
- **Limits:** one volume per stick (the first that validates), 512-byte
  sectors only, FAT12/16/32 only (no exFAT, no NTFS). The claim is the whole
  disk, not a partition, and a disk `/home` is mounted from is never offered,
  so none of its other partitions (a boot partition, say) is mounted.
- **Stopping and ejecting.** A daemon is ended by asking it: `mountd` calls
  the kernel's `STOP` (syscall 35, op 5) on the volume's provider, which
  refuses every new request from then on (`EIO`) and has the daemon's `NEXT`
  return `STOP_PENDING` once what was queued is answered. The daemon then
  writes everything back, drops the filesystem (clearing the dirty flag),
  flushes the device (SYNCHRONIZE CACHE), unregisters and exits `0`
  (`FATFUSE:STOPPED clean`). Native programs install no signal handlers, so
  a `SIGTERM` or `SIGKILL` lands wherever the task is, possibly in a FAT
  update: they are the fallback, not the way.
  - **Eject** (`os.lazy.mount.v1` `Eject`, the `eject` command): the same
    stop, but refused with `EBUSY` while a file is open on the volume or a
    task's working directory is in it (`HOLDERS`, op 6, names each task
    (by its program) and path from the descriptor tables and the open-file
    registry, mappings included; at most 64 of each, control characters
    shown as `?`). `LIST`, `STOP` and `HOLDERS` are `mountd`'s (or root's):
    by program, as the raw disk claim is, and a stop names the daemon's pid
    with the id so a reused id is never stopped by mistake. `-f` / `force` stops anyway; its open files then fail with
    `EIO`. The answer comes at once (`ejecting`); `Volumes` shows `ejected`
    when the daemon has exited `0` after an eject, and only then may the
    stick be pulled. A daemon that has not registered a mount (looking for a
    volume, or none on the stick) has nothing to flush and is ended outright.
    An eject that takes more than 45 s is killed and shown as `failed`; a
    final flush the stick refuses is exit `16` ("do not remove it").
  - **Logout** and **shutdown** are stops with `force`: `mountd` asks each
    daemon, waits for it (30 s after a logout; about 2 s at shutdown, inside
    the 3 s `init` gives the service) and kills only what did not finish. A
    disk that is gone has nothing left to flush and is killed at once.
  - Nothing of this needs `usbd` to do anything: the flush of an eject is
    the daemon's own `SYNCHRONIZE CACHE`. (START STOP UNIT is not sent: a
    flash stick does not spin down.)
- **A slow stick:** a failed read is that request's error alone, and the
  device's flush is sent only after something was written. The FUSE
  requests of a media mount have the block layer's patience (45 s, below its
  60 s `TAKEN_TICKS`), not a network daemon's 10 s.

## The read cache

The volume on a stick is opened *uncached* (`fs/mounts.rs::open_ext2`): the
write-back block cache flushes from the kernel task, which must never wait for
`usbd`, and a stick can be pulled. That left every read, metadata included, as
a round trip to the polled driver. Measured on a real PC with `/home` on a
stick, opening a directory or a file cost 0.27-0.33 s each (a desktop shell
that looked at its folder once a second kept the stick busy for ever).

`UserDisk` therefore keeps a **write-through read cache**
(`block/provider/readcache.rs`): clean 4 KiB pages of what was read, 512 per
disk, oldest out first.

- A read of 32 KiB or less is served from the pages when it is wholly there; a
  miss reads the whole pages around the request in one request and keeps them.
  Larger reads (file data) bypass it, neither using nor filling it.
- Writes are untouched in order and timing: each goes to the device before it
  returns. Pages it overlaps take the new bytes when it completes; a failed
  write drops them. So a page is never ahead of the device, and the cache
  holds nothing that needs writing back (nothing for the flusher, nothing to
  lose when the stick is pulled).
- A reader that missed stores its pages only if no write started or ended since
  it began (`ReadCache::epoch`), so a page read before a write landed is not
  kept.
- A dead disk answers `Io` before it looks at the cache, and a slot registered
  again starts empty.

## Durability

- ext2's sync paths flush the device; a provider flush is SYNCHRONIZE CACHE
  on the stick (a device that rejects it has no cache to flush).
- `usbd` also flushes a stick on its own one second after its last write, so
  a stick pulled without a shutdown keeps everything but its last second.
- **Shutdown** ([shutdown.md](../shutdown.md)): `init` does not stop `usbd`
  (`OUTLIVE` in `shutdown.rs`). The kernel's `power()` runs `sync_all`, which
  writes back and flushes `/home` through `usbd` and marks the volume clean;
  only then does the machine stop. The watchdog's forced stop kills `usbd`
  first, so the `/home` sync then fails fast and the volume stays dirty.

## Security

- **Capability and uid.** `CAP_BLOCK_PROVIDER` alone is not enough: the
  kernel also checks the uid, so a service that inherited the bit (no manifest
  row keeps it but `usbd`'s) cannot serve a disk.
- **Hostile device, hostile driver.** Every descriptor, CSW and SCSI reply
  is parsed from a copy by `libs/usbmsc` with checked lengths and bounded
  retries; the parsers are fuzzed. The kernel trusts nothing from `usbd`:
  lengths are the kernel's, tags must match the request in flight, data only
  ever lands in the bounce buffer, and a silent or dying driver costs a
  bounded wait. A provider can still return wrong bytes: the stick's content
  is untrusted like any removable medium's (ext2 parses it defensively,
  `nosuid` is forced).

## Testing

| Layer | What | Run |
|---|---|---|
| Host unit | `usbmsc` (41): golden descriptors (HS, SS with burst, composite), CBW/CSW, every recovery path against a fault-injecting model device, SCSI parsers. `xhci`: plus bulk TRBs, bulk contexts with burst, rings abandoned lap after lap | `cargo test -p usbmsc --features fuzz -p xhci` |
| Fuzz | `mscdesc`, `mscreply`, `mscsession` (seeded tests and cargo-fuzz) | `cargo test -p usbmsc --features fuzz` |
| Kernel | `provider_suite` (31): data path, splitting, flush, ext2 on a stick, the late mount, a 3000-request stress with transient errors, error statuses, forged and stale tags, silent and dying providers, the syscall gate and hostile lengths; the read cache: repeats stay off the stick, writes go through and update, a failed write forgets, a dead disk fails though cached, streams bypass, the epoch and eviction, a 3000-round random read/write soak against the device | `LAZYOS_TEST_FILTER=provider python tools/test/run.py --accel none` |
| End to end | QEMU with `qemu-xhci` and a `usb-storage` stick (MBR, ext2 `lazyhome`), the virtio boot disk and no home disk: log in on the console, write a file in `/home/user`, power off, boot again, read it back, power off; `e2fsck -fn` on the stick | `python tools/storage/run.py` |
| Lifecycle (kernel) | `provider_suite` (lifecycle.rs, claims.rs): a dead slot is reused with nothing of the old disk visible; live, scanned and claimed slots are kept; a stale generation never reaches a new disk; a stale provider handle is refused; a kernel-mounted disk is pinned; claim cycle (exclusive, generation-bound, released by death); the raw syscalls' gate (uid, capability, program) and hostile lengths; 400 plug/claim/write/unplug rounds in one slot | `LAZYOS_TEST_FILTER=provider python tools/test/run.py --accel none` |
| FAT volume | `fatvol`: FAT12/16/32, long and Unicode names, rename/truncate/sparse writes, write coalescing, the clean flag, a power cut after every write, 900 files through the cache, damaged boot sectors, tables and directory entries (no panic, no hang), MBR/GPT discovery, a model soak | `cargo test -p fatvol` (`--release soak -- --ignored` for the long one) |
| Automount rules | `mounttable::volumes`: one daemon per plug, session ownership, logout asks and then insists, no retry of a non-FAT stick, eject ownership and its deadline | `cargo test -p mounttable` |
| Eject (kernel) | `fuse_suite` (eject.rs): the media listing, stop and its refusal of new requests, a queued request answered first, holders named (open file, mapping, working directory), force, the syscall gate and short buffers, a 1000-round stop/re-register soak | `LAZYOS_TEST_FILTER=fuse_eject python tools/test/run.py --accel none` |
| Tray applet | `xui_app::removable`: the baseline is silent, arrival/eject/removal notices, coalescing, the menu and its actions, refusals, the drawn mask (Linux/WSL: `cargo test --lib removable` in `xui-app`). Desktop session: plug, tooltip and `Attention`, Open in Files, a refused eject from inside the volume, a clean eject, an unsafe pull; screenshots read | `python tools/storage/removable_run.py` |
| End to end (FAT) | The stick is plugged in over QMP, mounted at `/media/MY_STICK`, read, written, pulled, plugged in again, written and ejected (refused from inside, then clean), plugged in a third time and powered off with the volume mounted; then read on the host with the same library and `fsck.fat -n` (Docker, when present) | `python tools/storage/fat_run.py` |

## Not done

- UAS, LUNs other than 0, block sizes other than 512 bytes, more than one
  request in flight per stick. A stick behind a hub works like any device
  there, but QEMU's only hub is full speed, so that path is untested; its
  unplug is noticed by the hub's report, not by the transfer that fails.
- Re-mounting an *ext2* stick that was unplugged and plugged back in (a
  home stick, or a data stick): it comes back as a new disk, unmounted. FAT
  volumes are remounted by the automount.
- A kernel mount/unmount op for ext2 data sticks (and so an eject of one),
  exFAT, a Files "Devices" place (docs/usb-hotplug-plan.md P4, P8). An eject
  today is FAT only, through `mountd`.
- Booting the kernel itself from the stick is the bootloader's business
  (real-pc-boot-plan.md); this only serves `/home`.
