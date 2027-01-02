# POSIX shared memory

**What it is.** Memory with a name that several programs map: `shm_open`,
`ftruncate`, `mmap(MAP_SHARED)`, `shm_unlink`. The objects are files of a ramfs
mounted at `/dev/shm`, and the same objects are reached through Messenger
(`os.lazy.shm.v1`).

**Key files**

| Path | Role |
|---|---|
| `kernel/src/fs/mounts.rs`, `RamFs::shared_memory` | The mount, one instance in the native and the Linux table |
| `idl/shm.midl`, `kernel/src/ipc/kernel_services/shm.rs` | The Messenger interface ([kernel-services.md](kernel-services.md)) |
| `user/src/messenger/shm.rs` | The client for native programs |
| `kernel/src/process/linux/mmapvfs.rs`, `kernel/src/fs/openfile/pagecache.rs` | Shared mappings of files, which is all a mapping of an object is |
| `kernel/src/tests/ext2_suite/data_fds/shm/` | Tests and soaks |

## How it works

`shm_open` is not a system call: a C library opens `/dev/shm/<name>` and
`shm_unlink` removes that file. So the kernel needs the directory and nothing
else. Names, modes, owners, links, hard links and locks are the filesystem's.

* **Who may use an object** is its mode and owner. The directory is sticky
  (`1777`), so a program removes only its own user's objects.
* **How long it lives.** Until it is removed or the system stops. Removing it
  takes the name; programs that have it open or mapped keep it, and the name can
  be used again at once.
* **Coherence.** Every mapper has the same frames. `read`, `write` and the
  Messenger calls see what was stored through a mapping, and the other way round.
* **Waiting on it.** A futex in shared memory is one word for every process that
  maps it (`futex_queue.rs`), so `sem_open`, `sem_init` with `pshared` and
  process-shared mutexes, condition variables and barriers work across
  processes. The word is the file and the offset in it, so a waiter is found
  again after another process empties the object and fills it anew, and a file
  that is gone never lends its waiters to a new one.
* **An owner that dies.** A robust mutex (`set_robust_list`) in shared memory is
  marked and its next waiter woken however the process ends: by itself, by a
  signal, from another process, or by running another program
  (`process/linux/robust.rs`).
* **Semaphores are objects.** `sem_open` keeps its semaphores here: musl, which
  LazyOS programs are built with, under the very name, so `sem_open("/x")` and
  `shm_open("/x")` are one file; glibc as `sem.x`.
* **How much.** `/dev/shm` holds a quarter of `limit.scratch_max`, on top of what is in
  `/tmp`, so neither can fill the other, and full they take half the kernel's
  heap at most (but for a machine with the smallest heap). One user has at most half of that.
  Over it, `ftruncate` and `write` answer `ENOSPC`. An object is not sparse:
  `ftruncate` takes the whole size from the budget, and pages that are mapped
  are held a second time while they are (`memfd_create` has neither cost).
* **Programs** can be run from it. It is marked `nosuid`, as on Linux; no mount
  gives a set-id program other rights today.

## Through Messenger

`os.lazy.shm.v1` makes, lists, sizes, reads, writes and removes objects by name.
The kernel answers as the calling task, by the same file calls, so an object
made by either side is there for the other, and a caller gets nothing its own
file calls would refuse. It is for a native program that shares bytes with a
Linux one. It hands out no mapping: native programs that want common memory
send each other a `Buffer`, which needs no name.

`Read` and `Write` move 16 KiB at most and a `List` answer holds as much of
names, because that is what every client library has room for. An object that was
removed while a program has it open is not listed and cannot be named here. In
the directory it stays, as `.unlinked-<n>`, with the mode it had; that is how
every filesystem of the system keeps such a file.

A confined label sees nothing of `/dev/shm`, by path or through the interface,
unless its file rules name it, and the fixed baseline does not.

## A mount without a directory

The volumes hold no `/dev` of their own. A path may still go through it, because
a directory that only leads to a mount counts as one that anybody may search
(`Vfs::leads_to_mount`). It cannot be listed or changed there; the Linux layer
makes up what a listing of `/dev` shows.

## Its older relative

System V shared memory (`shmget`) has numbers instead of names, and is described
in [sysv-ipc.md](sysv-ipc.md).
