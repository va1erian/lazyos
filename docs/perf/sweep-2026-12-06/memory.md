# Memory, process and loader audit (kernel/src/mem, process, loader, limits, quota)

This was a static read only: nothing was built, run or edited. Impact ratings are my estimates; the confidence ratings say how sure I am the code behaves as described. Sorted by impact × confidence.

---

### 1. Every WebKit process launch makes a full copy-on-write copy of the browser UI process, holding the task-table lock
- **Refs:** `webkit/port/tree/Source/WebKit/UIProcess/Launcher/ProcessLauncherLazyOS.cpp:34-35,392`, `kernel/src/process/linux/procctl.rs:62-66,126`, `kernel/src/task/spawn.rs:323-325,337,385`, `kernel/src/mem/cow.rs:18-58,88-101`
- **What the user sees:** opening a tab or starting a WebProcess or NetworkProcess freezes the whole machine for a while, and the delay grows with the browser's memory. Afterwards the browser stalls on a storm of write faults.
- **Evidence:**
  - The launcher calls `pid_t pid = fork();` and justifies it with "musl's posix_spawn is a vfork-style clone the Linux ABI layer refuses". That comment is stale: `procctl.rs` already routes `CLONE_VM` without `CLONE_THREAD` to `task::spawn_vfork`.
  - `spawn_vfork` is not a real vfork. It is `spawn_fork_inner(Some(user_rsp))`, which calls `mem::clone_user_table(PhysAddr::new(pml4))`. The comment in `procctl.rs` saying "shared address space" is wrong.
  - `spawn_fork_inner` takes `let mut tasks = TASKS.lock();` (line 337) and holds it across `clone_user_table`. That walks every present leaf, takes the FRAMES lock once per page (`share_frame`), write-protects the parent and ends with `shootdown_all()`.
  - The child's `execve` then walks the copy again to free it (`task/memstate.rs:118`).
  - The parent then takes one COW fault per page it writes. Each one does a VMA lookup, a refcount check and a 4 KiB copy until the child has exec'd.
- **Fix:**
  - Make `CLONE_VM|CLONE_VFORK` a real vfork: the child shares the parent's PML4, and the parent blocks until the child calls `execve` or exits. `memstate` already gives `execve` a fresh table.
  - Switch the launcher to `posix_spawn`.
  - Separately, move `clone_user_table` out from under `TASKS`: build the child table first, then take the lock to install the slot.
- Effort M · Impact High · Confidence High · **perf (plus a misleading-comment bug)**

### 2. Program code and mapped files fault in one 4 KiB page at a time, with a heavy miss path
- **Refs:** `kernel/src/mem/filemap.rs:90-165`, `kernel/src/fs/openfile/mapping.rs:36-79` (`read_page`: 60, 64, 66, 78), `kernel/src/fs/ext2/fsimpl.rs:192-196`, `libs/ext2fs/src/cache/mod.rs:270-274`
- **What the user sees:** big programs (webd, LazyWeb+, Rust apps) start slowly. Every first touch of a code page is a separate fault and a separate synchronous disk read. Each read also waits for the OS volume lock (the "gate" in the code) if another task holds it, the same kind of stall as the `/home` stall seen before.
- **Evidence:** on every page-cache miss, `read_page` does:
  - `self.stat()`, which takes the volume gate;
  - `alloc_zeroed_frame()`, zeroing a frame it then overwrites;
  - `alloc::vec![0u8; want]`, a 4 KiB heap allocation, which is above `SMALL_MAX` (2048), so it goes through the slow first-fit list allocator with interrupts off;
  - `read_raw`, which takes the gate again;
  - `copy_to_frame`, a second copy.

  Nothing maps neighbouring pages (no fault-around). The block cache only reads ahead on *sequential* misses (`last_miss` heuristic), and code faults are scattered. The docs already admit "no read-ahead".
- **Fix:**
  - Read straight into the frame through `phys_to_virt`: no Vec, no zeroing except the tail past EOF.
  - Skip `stat` for `Kind::FileImage`, whose length is fixed while the file runs (ETXTBSY), and use the recorded length instead.
  - Add fault-around: on a miss, fill an aligned 64 KiB cluster into the cache with one read; on any fault, map up to 16 neighbouring cached pages inside the same VMA read-only/COW.
- Effort M · Impact High · Confidence High (code) / Med (size of the win) · **perf**

### 3. A program's cached code is thrown away when its last process exits, so relaunching starts cold
- **Refs:** `kernel/src/mem/uspace.rs` `free_user_table`, which calls `filemap::released` (`filemap.rs:251-262` → `mapping.rs` `release_pages` → `pagecache.rs` `trim`); `kernel/src/fs/openfile/registry.rs:88-98`; `kernel/src/fs/openfile.rs:435`; `kernel/src/fs/ext2/cache.rs` (`MAX_PAGES = 8192`, 1/32 of RAM)
- **What the user sees:** closing and reopening the browser, an editor or any big app pays the whole cold start again.
- **Evidence:**
  - `trim` drops every clean page whose refcount is 1, i.e. that nothing maps.
  - The last `OpenFile` drop runs `open.retain(|entry| !Arc::ptr_eq(entry, inode))`, so the `Inode` and its `PageCache` are freed.
  - The block cache is at most 32 MiB (1/32 of RAM), smaller than a WebKit binary, so the code is read from disk again, page by page (see finding 2).
- **Fix:** keep the clean page caches of recently run image inodes in a small LRU, keyed by node and generation, after the last close. Release them under memory pressure and on the out-of-frames path (finding 4). Writers are already excluded by ETXTBSY while it runs; drop the entry when the file is opened for writing.
- Effort M · Impact Med-High · Confidence High · **perf**

### 4. When memory runs out, the faulting process is killed with nothing reclaimed first, and its memory only comes back at reap
- **Refs:** `kernel/src/arch/idt.rs:393-415`, `kernel/src/mem/oom.rs:30-66`, `kernel/src/fs/flusher.rs:38,73-76`, `docs/architecture/limits.md` ("Running out of memory")
- **What the user sees:** while the browser grows, whatever happens to fault next dies. That can be the compositor, a shell or an editor with unsaved work. More processes can then die in a cascade before the frames come back.
- **Evidence:**
  - `if starved && from_user(saved_cs) { crate::mem::oom::kill_current(); }` runs with no reclaim attempt.
  - `shrink_cache` only runs from the 5-second flusher, when `stats.free < stats.total / 16`.
  - The docs admit two limits: "the victim is always the process that faulted (not the largest)" and "its frames come back when its parent reaps it".
- **Fix:**
  - On `OutOfFrames`, first shrink the block caches with `try_enter` (no waiting), then trim clean page-cache and LRU pages, then retry the fault once.
  - Choose the victim by badness: largest PSS or USS, never `xuid` or the system uids.
  - Free the victim's user pages at kill time (`unmap_range` over its VMAs) instead of waiting for `wait4`.
- Effort M · Impact High when it hits · Confidence High · **bug/perf** (the last two points are already documented gaps)

### 5. The VMA registry is a global, linearly scanned list that is rebuilt on every change
- **Refs:** `kernel/src/mem/vma/mod.rs:57-70` (`prune`, files × VMAs), `:73-75`, `:86-88`, `:247-265` (`insert_in`: drain, rebuild, sort, merge), `:279-314`, `:317-321` (`find`), `:415-438`; `kernel/src/process/linux/mem.rs:323-339` (`first_free_range`); callers on the fault path at `pagefault.rs:59,117` and `filemap.rs:96,143`
- **What the user sees:** JIT and malloc-heavy apps (JavaScriptCore, musl mallocng, LazyWeb+) slow down as their mapping count grows. Every page fault, `mmap`, `munmap` and `mprotect` costs time proportional to the number of mappings, with interrupts off, behind one machine-wide spin lock.
- **Evidence:**
  - The comment says "A `Vec` scan is fine at this scale (a handful of spaces, a handful of VMAs each)."
  - `first_free_range` calls `vma::list(table)` (a clone of the whole list) and sorts a list that is already sorted, on every non-fixed `mmap`.
  - `insert_in` allocates a new `Vec` of n+2 entries, sorts and merges on every insert.
  - A file fault does three lookups: `find`, `file_of`, `find`.
- **Fix:** one `BTreeMap<start, Vma>` per space (or a sorted Vec with binary search). Find the space through a map keyed by PML4, or a per-task `Arc<Space>`. Search for gaps on the map. Keep `files` in a map and prune only the ids that were removed.
- I could not measure real VMA counts.
- Effort M · Impact Med · Confidence High (code) / Low (real VMA counts) · **perf**

### 6. Shared memory maps (memfd and shared anonymous) are filled eagerly, and mapping an existing memfd can fail under memory pressure
- **Refs:** `kernel/src/process/linux/mmapfile.rs:44-45` (`fits_in_memory`), `:55`, `:92`, `:126-163` (`install`); `kernel/src/mem/memfd.rs:146-168`; `kernel/src/ipc/shared/registry.rs` `alloc_frames` (`grep -n alloc_zeroed_frame` gives 237)
- **What the user sees:** large shared buffers (WebKit SharedMemory, window surfaces) take a long syscall that allocates, zeroes and maps every page up front. When memory is low, mapping a memfd that *already exists* fails with ENOMEM, so painting or IPC fails.
- **Evidence:**
  - `fits_in_memory` checks `len / PAGE <= frame_stats().free` before `map_memfd`, even when every page of the memfd is already resident and needs no new frame.
  - `install` loops `frame_for(...)` → `page_for_mapping` → `alloc_zeroed_frame` for every page of the range.
  - The docs already note that no fault path for shared memfd pages exists yet.
- **Fix:**
  - Count only holes in `fits_in_memory`, or drop it for memfds and let `page_locked` fail.
  - Add a demand-fault path for `Kind::Shared` and `SharedAnon`: look the page up in the memfd's `pages` map and map it with `pte::SHARED`.
- Effort S (the check) / M (demand faulting) · Impact Med · Confidence High · **bug + perf**

### 7. The System Monitor's Memory tab walks every page of every process once a second
- **Refs:** `kernel/src/mem/accounting.rs:108`, `:140-171`, `:174-189`, `:221-249`; `xui-app/src/bin/sysmon.rs:181-190`
- **What the user sees:** while that tab is open, the desktop hitches once a second. The walk takes "milliseconds (more with gigabytes of shared pages)", per the comment in `webd/src/memory.rs`. Interrupts are taken at poll points, but no other task can run during it.
- **Evidence:**
  - Each leaf calls `frame_refcount`, which takes the FRAMES lock.
  - Shared leaves go into a `Vec` of up to `MAX_SHARED_LEAVES = 1<<19` entries of 24 bytes (up to about 12 MiB from the kernel heap) plus a `BTreeMap`. The kernel heap never shrinks, so that peak stays allocated.
- **Fix:** keep the per-space counters incrementally (at map and unmap time), or cap the scratch memory and have sysmon poll every 5 s. At minimum, reuse a preallocated scratch buffer.
- Effort M · Impact Low-Med · Confidence Med · **perf**

### 8. Kernel heap allocations above 2 KiB use a slow first-fit list, including on hot paths
- **Refs:** `kernel/src/mem/heap.rs` (`allocate_first_fit`; `SMALL_MAX = 2048`)
- **What the user sees:** the system gets slower over a long session. Every allocation above 2 KiB walks a free list, and `linked_list_allocator` frees in time proportional to the list length, with interrupts off.
- **Evidence:** hot users of this path:
  - the 4 KiB Vec on each page-cache fill (finding 2);
  - the VMA `Vec` rebuilds (finding 5);
  - 48 KiB kernel stacks per thread;
  - the shared-buffer frame `Vec`s;
  - the loader's 128 KiB chunk.

  The heap never shrinking is a documented choice.
- **Fix:** add page-backed size classes (4, 8, 16, 64 KiB) or a buddy allocator for medium sizes, and remove the hot-path allocations named above.
- Effort M · Impact Low-Med · Confidence Med · **perf**

### 9. Program loading zeroes data-segment frames it then overwrites
- **Refs:** `kernel/src/process/loader.rs:394` (`alloc_zeroed_frame`) followed by `copy_segment` at `:405-421`
- **What the user sees:** a little extra launch time for programs with large writable data segments, such as C++ `.data.rel.ro`.
- **Fix:** use `alloc_frame` and zero only the partial head and tail bytes of each page.
- Effort S · Impact Low · Confidence High · **perf**

### 10. With `LAZYOS_SMP=1` only: TLB flushes go to every CPU
- **Refs:** `kernel/src/mem/pagefault.rs:91` (`tlb::shootdown(va, 1)` on every COW copy), `kernel/src/mem/tlb.rs:47-51` and `kernel/src/arch/smp/shootdown.rs:147-171` (posts to every online CPU), `kernel/src/mem/unmap.rs:11-61` (a round trip every 32 frames), global `FRAMES` and `SPACES` locks
- **What the user sees:** on SMP builds, a COW storm or a large `munmap` sends interrupts to every core. SMP is opt-in and runs under a big kernel lock, so this matters least today.
- **Fix:** track which CPUs are running each address space and send shootdowns only to those. Make the batch size larger than 32 frames.
- Effort M · Impact Low · Confidence High · **perf**

### 11. Stale documentation and comments
- `docs/architecture/physical-memory.md` (last line) says "no page cache"; one exists in `fs/openfile/pagecache.rs`.
- `docs/architecture/virtual-memory.md` says "TLB: single CPU" and that a multi-CPU kernel would need shootdowns; `mem/tlb.rs` already does them.
- The `procctl.rs:64-65` comment calls the vfork child a "shared address space"; it is a copy-on-write copy.
- The launcher comment says `posix_spawn` is refused; it no longer is.
- Effort S · Impact Low · Confidence High · **cleanup**

**Small extra:** `PageCache::has_dirty` (`pagecache.rs:96`) scans every cached page of every open file on each flusher round and on each due deferred commit. A dirty counter would make it constant-time. Low impact.

---

**What I could not check:** no timings, VMA counts or memory sizes for webd and LazyWeb+ (no QEMU, no build), so impacts are estimates. I did not read the kernel-heap `grow` path, `mem/protect.rs`, `limits/derive.rs` in detail, the native `spawnv.rs` path, or ext2 `read_node` internals. The SMP paths I only skimmed, since SMP is opt-in.