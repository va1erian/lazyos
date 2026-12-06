# Storage audit: what makes users wait (static read only, nothing measured)

I found 13 problems. Six of them are confirmed in the code and likely to cause stalls users notice; seven matter less or are less certain. Every file:line below is one I read. Two kinds of tag: **[new]** means nothing in the docs or memory mentions it; **[documented, open]** means the docs admit the trade-off but it is still unfixed.

---

### 1. The USB disk path splits every batched transfer into one round trip per 4 KiB block [new]
- **Refs:** `kernel/src/block/provider/request.rs:207-293` (`impl BlockDevice for UserDisk`: it has no vectored methods); trait defaults at `kernel/src/block/mod.rs:137-157,162-182`; `libs/ext2fs/src/cache/flush.rs:92-96` (`write_run` passes one 4 KiB page per block); `fill` in `libs/ext2fs/src/cache/mod.rs` (read-ahead uses the same page list); `Partition` forwards to the disk unchanged (`partition.rs:206-226`).
- **What the user sees:** `/home` on a USB stick, and the whole OS on a USB-root boot, run about 10x slower than they need to.
  - Every commit, read-ahead and dirty-limit flush takes N round trips to `usbd` instead of N/16.
  - App launch from a USB root pays one round trip for every 4 KiB of read-ahead.
  - The `FS:DEFERRED` piece bound does not hold. Pieces stop between ext2 runs (`cache/piecewise.rs:104-111`), and one 256 KiB run is 64 round trips, so one piece can far exceed `PIECE_NS = 25 ms`.
- **Evidence:** `mod.rs:150-155`: `for buf in bufs { self.write_sectors(at, buf)?; ... }`. The `deferred.rs` docs say "685 blocks held the gate for 1.37 s", which is exactly 2 ms per block, i.e. one stick round trip per block.
  - Each 4 KiB read also goes through the provider's read cache (`BYPASS_BYTES = 32 KiB`, `readcache.rs:40`). Read-ahead therefore never bypasses it and pushes out the metadata it is meant to hold.
- **Fix:** implement `read/write_sectors_vectored(_with)` on `UserDisk`. Gather the segments into the existing 64 KiB bounce buffer per transfer, and consider raising `MAX_REQUEST_BYTES` and `usbmsc::MAX_TRANSFER` (both 64 KiB) to 256 KiB.
- **Effort** S · **Impact** High · **Confidence** High · **perf**

### 2. Every `write(2)` through a file descriptor takes both mount-table locks and enters the volume lock 2-3 times [new]
- **Refs:** `kernel/src/fs/openfile.rs:367-381`, `kernel/src/fs/nodes.rs:34-41`, `kernel/src/fs/coherence.rs:46-54,77-79`, `kernel/src/fs/vfs/cache.rs:63-80`.
- **What the user sees:** WebKit's cache writes and other bulk writers stop and start, and any `write()` (even to `/tmp`) waits behind an unrelated path operation that is itself waiting on a disk or a FUSE daemon. This breaks the stated design, "Open files are read and written by node … without that lock" (`fuse/mod.rs` docs).
- **Evidence:** each write does, in order:
  1. `node.write` (volume lock);
  2. `node.stat()` (volume lock again);
  3. `abi_refresh` → `abi_with(...)` (Linux table lock, blocking);
  4. `abi_changed` → `with(|vfs| apply(..Content))` (native table lock, blocking) → `forget(path)`.
  - When the native table has not cached that path (WebKit files are only touched through the Linux side), `forget` runs `self.inodes.keys().any(..)` (O(N)), then `self.mounts[mount].fs.stat(&rel)`. That is a full lookup from the root inside the ext2 library, taking the volume lock a third time while holding the native table.
- **Fix:**
  - Refresh the metadata only when the size or mtime changed in a way a cached stat would show, or refresh it lazily.
  - Use try-locks (skip the refresh if the table is busy and mark the entry stale instead).
  - Key the cross-table forget by inode, never by a library path lookup.
- **Effort** S-M · **Impact** High · **Confidence** High (code); Medium on the measured share · **perf**

### 3. Path calls hold the mount table while they wait for disk I/O or a FUSE daemon [documented, open]
- **Refs:** `kernel/src/fs/mod.rs:180-182` (`with` = `FS.lock()` around the whole call); e.g. `vfs/cache.rs:102` `self.mounts[mount].fs.stat(&rel)` runs inside it; `fuse/mod.rs` doc section "The mount table lock"; `REQUEST_TICKS = 1000` and `DEAD_AFTER_TIMEOUTS = 2` (`fuse/mod.rs:92,107`).
- **What the user sees:**
  - One slow volume (a USB `/home` mid-commit, a writer flushing its dirty limit) stalls every native path syscall on every volume, including `/` and `/tmp`.
  - An SMB server that stops answering freezes every native open/stat/readdir in the system for 10-20 s.
- **Evidence:** the `block-cache.md` docs say: "a path syscall that meets the gate still waits for it holding its mount table". The `FlushTarget` pattern (`vfs/mountops.rs:66-81`) shows the fix already exists, but only fsync uses it.
- **Fix:**
  - Generalise `FlushTarget`: resolve the mount and check permissions under the table lock, clone the `Arc<dyn Filesystem>` and the relative path, release the lock, call the filesystem, then retake the lock to update the cache. That retake needs a generation check so a concurrent rename does not leave a stale cache entry.
  - Do FUSE first: it is the worst case and its cache is time-limited anyway.
- **Effort** L · **Impact** High · **Confidence** High · **perf / bug (FUSE)**

### 4. The 5 s flusher holds the native table across whole, single-step commits of in-kernel disks [new in part]
- **Refs:** `kernel/src/fs/flusher.rs:39` (`try_with(|vfs| vfs.writeback_all(pressure))`); `vfs/mountops.rs:106-114`; `kernel/src/fs/ext2/cache.rs:152` (`self.volume.writeback()`, a whole commit = write back everything + apply frees + `io.flush()`, `libs/ext2fs/src/commit.rs:108-129`); it runs on the kernel task inside `without_interrupts(kernel_section)` (`mux.rs:83`).
- **What the user sees:** a hitch every 5 s whenever anything has been written to an AHCI/NVMe/virtio volume (the root on an installed PC). For the length of a commit (up to the dirty limit, 16 MiB on a big machine), every native path syscall waits and the volume lock is held.
- **Evidence:** `deferred_service` (`flusher.rs:61`) already copies `vfs.filesystems()` and drops the table. The periodic path does not. Only provider (USB) volumes get the stepwise commit (`deferred.rs:191-224`).
- **Fix:** use `filesystems()` in `service()` the same way, and commit kernel-driven volumes with `writeback_piece` too (bounded holds, device flush outside the volume lock).
- **Effort** S (table) + M (stepwise) · **Impact** Med-High · **Confidence** High · **perf**

### 5. A writer that hits the dirty limit flushes the whole cache while holding the volume lock [documented, open]
- **Refs:** `libs/ext2fs/src/cache/mod.rs:217-218` (`if self.dirty >= self.dirty_limit { self.relieve(io)?; }`); `cache/journaled.rs:40-46` (`relieve` = `flush(io)`, every dirty block); `dirty_limit = blocks/2` (`cache/memory.rs:81`).
- **What the user sees:** copying a large file or a sustained download onto `/home` on a stick blocks every other `/home` user for the whole flush, about 1 s per half-cache at stick speed. Combined with #3, the whole system stalls. This is the #940 symptom coming back under bulk writes, because the stepwise commit only covers the timer path.
- **Evidence:** the `deferred.rs` docs say "a writer that fills the dirty limit writes back in its own context". It is a single unbounded flush.
- **Fix:** relieve down to a low watermark, in pieces, letting go of the volume lock between them (reuse `writeback_piece`); or slow the writer down Linux-style (the writer itself writes a bounded piece per call).
- **Effort** M · **Impact** High on USB, Med elsewhere · **Confidence** High · **perf**

### 6. Native `fsync` flushes the whole volume and marks it clean, so the next write anywhere pays a synchronous superblock write plus a device flush [new]
- **Refs:** `kernel/src/process/fsops.rs:310` → `kernel/src/fs/mod.rs:316-320` (`flush_target(id, path, true)`: whole = `Ext2::flush`); `libs/ext2fs/src/state.rs:69-78` (`mark_dirty`: `store_state` + `write_back` + `io.flush()` inside the next writer).
- **What the user sees:** every confd settings commit (and `accountsd`, `keyd`, `pkgd` fsyncs) does all of the following under the volume lock:
  - writes back everything every program left dirty (WebKit's cache included);
  - flushes the device;
  - writes the clean marker.
  The next write by anyone then pays a synchronous superblock write and flush. On a USB `/home` this is a whole commit done in one step.
- **Evidence:** the Linux side already passes `whole=false` (`process/linux/filesys.rs:138`) and gets the narrow `flush_node`.
- **Fix:** pass `whole=false` for a native fsync of a regular file. Keep the whole flush for directories and `sync`.
- **Effort** S · **Impact** Med · **Confidence** High · **perf**

### 7. AHCI and NVMe cache flushes busy-wait with interrupts off [new]
- **Refs:** `kernel/src/block/ahci/device.rs:66-68` and `kernel/src/block/nvme.rs:425-427` (`iowait::wait_until(Wait::Spin, ...)`); callers include:
  - every ext2 barrier (`libs/ext2fs/src/commit.rs:196`; unlink/link/mkdir/rmdir/rename/truncate each barrier 1-4 times, `links.rs:129,191,238`, `rename.rs`);
  - the 5 s commit (`commit.rs:128`);
  - fsync's flush outside the volume lock (`ext2.rs:179-184`).
- **What the user sees:** on real SATA or NVMe hardware, each FLUSH CACHE (ms on SSDs, tens of ms on HDDs) stops task switching on that CPU. WebKit's cache churn (many unlinks) turns into a string of these.
- **Evidence:** QEMU cannot show this: the virtio flush is a no-op (`virtio.rs:459-463`, "No feature bits are negotiated"). On the USB box the flush was cheap, so I have no hardware number.
- **Fix:** add `flush_with(wait: Wait)` to `BlockDevice`. Have `SharedIo::flush` pass `self.0.wait()`, and `flush_device` pass `MaySleep`.
- **Effort** S · **Impact** Med (hardware-dependent) · **Confidence** Med · **perf**

### 8. ramfs (`/tmp`, `/transient`) copies the whole file on every append [new]
- **Refs:** `kernel/src/fs/ramfs/space.rs:93-99` (`held_after`: on growth, the reserve is exactly the new length); `space.rs:163-167` (`try_reserve_exact(new_len - old_len)`); called from `nodeio.rs` `write_ino` under the ramfs `spin::Mutex`; the heap (`mem/heap.rs`) only implements `alloc`/`dealloc`, so `realloc` is allocate + copy + free.
- **What the user sees:** writing a large file into `/tmp` costs O(n²): a 64 MiB file written in 64 KiB pieces copies about 32 GiB. Each copy is a long interrupts-off stretch with no poll point.
- **Fix:** grow the reserve geometrically (e.g. `max(new_len, 2*cap)`, clamped to the caps, falling back to exact); or store pages (`Vec<Box<[u8; 4096]>>`) instead of one contiguous Vec.
- **Effort** S · **Impact** Med (depends on who writes big files to `/tmp`) · **Confidence** High · **perf**

### 9. The dentry cache has no size limit, and each invalidation scans all of it, twice per table [new]
- **Refs:** `kernel/src/fs/vfs.rs:83` (`BTreeMap`; cleared only at unmount, `vfs/mountops.rs:170`); `kernel/src/fs/vfs/cache.rs:147-178` (`dentry.retain(..)` over every entry, then a `keys()` scan with `starts_with`); `forget` `cache.rs:63-80` (`inodes.keys().any`). `coherence.rs` repeats this on the other table.
- **What the user sees:** after a long session (WebKit cache, `find`, package installs) the map holds tens of thousands of entries. Every unlink/rename/rmdir/setattr then does 2-4 full scans with the table lock held and interrupts off, which slows cache cleanups and grows the kernel heap.
- **Fix:**
  - Descendants of `rel/` are contiguous in the `(mount, path)` order, so use `range()` instead of a full scan.
  - Run the `ino` sweep only when `nlink > 1`.
  - Cap the cache (LRU or clock) and prune it.
- **Effort** S · **Impact** Med · **Confidence** Med (the code is clear; real entry counts are unmeasured) · **perf**

### 10. Shared-library and program page faults fill one 4 KiB page at a time, with no fault-around [new]
- **Refs:** `kernel/src/mem/filemap.rs:90-160` (one page per fault); `kernel/src/fs/openfile/mapping.rs:36-80` (`read_page`: `stat()` (volume lock), `alloc_zeroed_frame`, a 4 KiB heap `Vec`, `read_raw` (volume lock again), copy into the frame).
- **What the user sees:** big programs and `.so` files (WebKit) start slowly. Each touched page costs 2 lock entries, a zero-fill, a heap allocation and two copies, and the data is held twice (ext2 block cache plus page cache). Random access misses read-ahead, which only fires within 64 blocks of the last miss. On a USB root, each such page is one round trip (see #1).
- **Fix:** fill and map, say, 16 neighbouring pages per fault in one lock hold (read straight into frames, skip the zero-fill and the Vec); use the known size instead of a `stat` per page.
- **Effort** M · **Impact** Med · **Confidence** Med · **perf**

### 11. No caching of "file not found", and ext2 lookups start from the root with a linear directory scan [new]
- **Refs:** `vfs/cache.rs:91-108` (only successful lookups are inserted); `libs/ext2fs/src/dir.rs:47-95` (`resolve` from `ROOT_INO`; `find_entry` copies and scans every directory block). The library also re-resolves paths the VFS already knows, e.g. `FlushTarget::run` → `open_node(rel)`.
- **What the user sees:** library-path and font probing, and large directories (WebKit cache `Resource/` folders), cost O(depth × directory size) per lookup or create, with the volume lock held.
- **Fix:** short-lived cache entries for "not found", dropped on create in the parent; a per-directory name→inode cache in the library.
- **Effort** M · **Impact** Low-Med · **Confidence** Med · **perf**

### 12. The provider read cache duplicates the ext2 cache [new]
- **Refs:** `kernel/src/block/provider/readcache.rs:1-40` (its own docs say it "still serves what reads the disk below it (the mount probe, a raw claim)").
- **What the user sees:** nothing directly; ext2 is now cached on provider disks, so every 4 KiB read and write also pays for staging, a copy and a map insert into this cache.
- **Fix:** keep it only for raw claims and the mount probe, and skip it for requests from a mounted volume.
- **Effort** S · **Impact** Low · **Confidence** Med · **cleanup**

### 13. The block cache is capped at 32 MiB per volume whatever the RAM [new]
- **Refs:** `kernel/src/fs/ext2/cache.rs:26-27,48` (`MAX_PAGES = 8192`).
- **What the user sees:** on an 8-16 GB machine the warm set of a browser plus desktop does not fit, and the page cache (#10) re-reads through it. The dirty limit (half the cache) also sets the size of the stall in #5.
- **Fix:** raise the cap with RAM, and decouple the dirty limit from the size, with a fixed absolute bound per volume tied to device speed.
- **Effort** S · **Impact** Low-Med · **Confidence** Low-Med · **perf**

---

**Could not check:** nothing was measured (no QEMU, no hardware), so all impact is inferred from code and doc numbers. I did not review `libs/fatvol` or the `fatfuse`/`smbfs` daemons (beyond the kernel FUSE seam), the ATA PIO write path, the JBD2 journal commit path, `openfile::writeback_all` and the shared-mapping write-back, the ext2 truncate and orphan paths beyond their barriers, or the SMP lock behaviour of the volume lock under several CPUs.
