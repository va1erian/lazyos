# System V IPC

**What it is.** Shared memory segments, message queues and sets of semaphores
that programs find by a number: `shmget`, `msgget`, `semget` and what goes with
them. Databases, X clients, `fakeroot` and many older programs use them. The
same objects are reached through Messenger (`os.lazy.sysvipc.v1`).

**Key files**

| Path | Role |
|---|---|
| `kernel/src/ipc/sysv.rs` | What the three kinds have in common: errors, and the rule for sandboxes |
| `kernel/src/ipc/sysv/table.rs` | The objects of a kind: by id, by key, who may use them, how many there may be |
| `kernel/src/ipc/sysv/shm.rs` | Segments, and who has them attached |
| `kernel/src/ipc/sysv/msg.rs` | Message queues |
| `kernel/src/ipc/sysv/sem.rs`, `sem/engine.rs` | Sets of semaphores: operations, those that wait, and undo |
| `kernel/src/process/linux/sysv*` | The system calls 29 to 31, 64 to 71 and 220, and `/proc/sysvipc` |
| `idl/sysvipc.midl`, `kernel/src/ipc/kernel_services/sysvipc.rs` | The Messenger interface ([kernel-services.md](kernel-services.md)) |
| `user/src/messenger/sysvipc.rs` | The client for native programs |
| `kernel/src/tests/sysv_suite/` | Tests and soaks |

## How it works

* **Who may use an object** is its mode, asked at every call: the bits of its
  owner (or creator), of their group, or of the others. Its owner, its creator
  and root may give it away or remove it, whatever the mode says.
* **How long it lives.** Until it is removed or the system stops. A segment that
  is attached when it is removed stays for those who have it, and its key is free
  at once. A call that waits for a queue or a set that is removed answers
  `EIDRM`.
* **Ids.** An id says the object's place in its table and counts up, so the id of
  a removed object does not lead to the next one in its place.
* **How much.** 256 objects of each kind, 64 of them one user's. Who made an
  object pays for it, also after giving it away.

  | Kind | Limits |
  |---|---|
  | Segment | Pages are its creator's memory, and count as a `memfd`'s do ([shared-memory.md](shared-memory.md)); an address space has 256 attached at most |
  | Queue | 16384 bytes and 1024 messages; a message has 8192 bytes at most |
  | Set | 250 semaphores up to 32767; 100 operations in a call; 1024 entries to undo |

* **Attaching.** `shmat` maps the segment as a shared mapping, and the mapping
  holds an `Attachment` (`mem/vma/types.rs`, `Backing::Segment`), one for all its
  parts, wherever `mremap` puts them. What copies an address space copies that
  too, and what drops the last part drops it: `fork`,
  `munmap`, `execve` and the end of a process count right without knowing of
  segments. One that was attached to be read cannot be made writable.
* **Semaphores that wait.** The operations of a call that must wait stay with the
  set, and whoever makes them possible does them, in the order they came. So a
  waiter has its turn even if the value is right for a moment only, and no time
  goes by between a value being there and its being taken. When that lets very many
  through, one after the other, those that were let through do the rest
  (`State::go_on`), so no call holds the kernel for all of them.
* **Undo.** An operation with `SEM_UNDO` is taken back when the process ends:
  once none of its threads runs, and before its number can be another's
  (`task/robust.rs`, `task/lifecycle.rs`). `SETVAL` and `SETALL` forget what was
  to be taken back.
* **Confined programs.** A number says nothing about whose an object is, so a
  sandbox's rules cover all of them together as `/proc/sysvipc`: a rule to read
  that path lets it use objects to read, one to write lets it change, make and
  remove them. Without one it has none: what every sandbox may read of `/proc`
  leaves this out
  ([process-sandbox.md](process-sandbox.md)). The modes are asked besides.
* **`ipcs`** reads `/proc/sysvipc/{msg,sem,shm}` and the limits in
  `/proc/sys/kernel`. As on Linux they list every object to everybody, but not
  what is in it.

## Through Messenger

`os.lazy.sysvipc.v1` opens, lists, looks at, gives away and removes the objects,
reads and writes segments, sends and receives messages, and operates on
semaphores. The kernel answers as the calling task with the functions the system
calls use. What a Linux program writes to memory it has attached is what
`ReadSegment` gives, and a semaphore that is raised here lets a waiting `semop`
go on. A call waits 10 seconds at most and answers `ETIMEDOUT`.

It is for a native program that talks to a Linux one. Two native programs share a
`Buffer` and send messages over channels, which carry objects and need no number
that anyone may guess.

## What is missing

* Huge pages (`SHM_HUGETLB`, `EINVAL`): there are none.
* `MSG_COPY`, which looks at a message and leaves it (`ENOSYS`, as on a Linux
  built without checkpoints).
* Setting the limits: the files in `/proc/sys/kernel` can only be read.
* IPC namespaces. Everybody has the same objects.
* `clone` with `CLONE_SYSVSEM` and without `CLONE_THREAD`: such a process has its
  own operations to undo.
* `shm_lpid` is who attached or detached a segment by call; a process that only
  ended is not named.
