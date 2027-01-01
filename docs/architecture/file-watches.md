# File watches

**What it is.** A program asks to be told when files change or are used, instead
of looking again and again: Linux's `inotify`, and the same through Messenger
(`os.lazy.fswatch.v1`).

**Key files**

| Path | Role |
|---|---|
| `kernel/src/fs/watch.rs` | What the filesystem layer reports, and when |
| `kernel/src/fs/watch/table.rs` | Who watches what, the events that wait, what a user may take |
| `kernel/src/fs/watch/table/steps.rs` | What is done to many watches at once, in steps |
| `kernel/src/fs/watch/watcher.rs` | The object behind a descriptor: adding, reading, waiting |
| `kernel/src/process/linux/inotify.rs` | The system calls 253 to 255 and 294 |
| `idl/fswatch.midl`, `kernel/src/ipc/kernel_services/fswatch.rs` | The Messenger interface ([kernel-services.md](kernel-services.md)) |
| `user/src/messenger/fswatch.rs` | The client for native programs |
| `kernel/src/tests/ext2_suite/data_fds/watches/` | Tests and soaks |

## How it works

* **Where events come from.** The functions in `fs` that change a file report it
  after the change and only if it was made, whoever asked: a Linux call, a
  native call or a Messenger service. Opening, reading and closing are reported
  by the open file (`fs/openfile.rs`), to the directory it was opened in and to
  the watches on the file. A change of names is reported before the lock on the
  names is given back, so events come in the order of the changes. While nobody watches anything, a report is
  one atomic load.
* **What a watch is on.** A name, in the form the open-file registry uses, so
  `/tmp/x` and `/transient/x` are one. It follows the file through renames, also
  of a directory above it. It ends when the file is removed, for a file still
  open when that is closed, when its filesystem is unmounted (`IN_UNMOUNT`), or
  when another is mounted over it.
* **Who may watch.** Whoever may read the file or directory, judged when the
  watch is set, under the lock that keeps its name from being given to another
  file meanwhile. A sandbox's file rules count ([process-sandbox.md](process-sandbox.md)).
* **How much.** One user has 32 watchers and 8192 watches, or 1 MiB of their
  paths. Watches that a rename takes to a longer path cost more; those the user
  may not have any more end (`IN_IGNORED`). A watcher keeps 1024 events, or 128 KiB
  of them; later ones are lost, and it is told so once (`IN_Q_OVERFLOW`). The same
  event twice in a row is told once. Programs read the numbers in
  `/proc/sys/fs/inotify/`; nobody sets them.
* **Locks.** One lock for all of it, a leaf. Who is to be woken is collected
  under it and woken after. A watcher's end, a directory's rename and an
  unmount can concern thousands of watches: they go about 64 at a time, with the
  lock released in between, so that interrupts are taken.

## Through Messenger

`os.lazy.fswatch.v1` opens a watcher, adds and removes watches, and reads the
changes. The kernel answers as the calling task. The descriptor is the one
`inotify_init` gives, in the caller's own table, so either kind of call works on
it, and a loop that waits for descriptors can wait for it. A `Read` waits 10
seconds at most and answers `ETIMEDOUT`.

## What is missing

* What is done by another hard link of a watched file is told only if it is done
  with the file open, and the file is open by the watched name too. Removing the
  watched name ends the watch though the file has others.
* A FAT volume takes a name in capitals or not, but a watch is on the name as it
  was written, and is told of what is done under the same spelling.
* Native programs open no file in the kernel: what they change is told, but not
  that they open, read or close (`0x1`, `0x8`, `0x10`, `0x20`). To learn that a
  native program saved a file, watch for `0x2` and `0x80`.
* Opening and listing a directory, and reading and writing a FIFO, are not told.
* Changes that a user-space filesystem's daemon learns of by itself (another
  client of a network share) are not told, as on Linux.
* Files that are in no filesystem cannot be watched (`ENOENT`): `/proc`, `/dev`,
  and those the Linux layer makes up in `/etc` (`resolv.conf`, `hosts`).
* `fanotify`.
* `/proc/<pid>/fdinfo`, where Linux lists a watcher's watches (LTP `inotify12`).
* A program whose own working directory is renamed keeps the old path, watched
  or not (LTP `inotify02`).

LTP's `inotify09` races two threads for 150 seconds and runs out of the time the
harness gives a test. The soaks (`linux_inotify_soak_*`) race the same calls for a shorter time.
