# Interfaces the kernel serves itself

**What it is.** A few Messenger interfaces answered by the kernel, inside the
caller's own call, instead of by a service task: `os.lazy.vfs.v1` (files by path:
symbolic links and what goes with them, [FIFOs](fifos.md),
[extended attributes](xattrs.md) and
[copies from file to file](filesystem.md)),
`os.lazy.identity.v1` (the caller's own ids, [identity.md](identity.md)),
`os.lazy.process.v1` (the processes of the system, [procfs.md](procfs.md)),
`os.lazy.memory.v1` (keeping the caller's own memory in,
[virtual-memory.md](virtual-memory.md#memory-that-stays-in)),
`os.lazy.shm.v1` (shared memory objects by name,
[shared-memory.md](shared-memory.md)), `os.lazy.signal.v1` (signals,
[wait-signals.md](wait-signals.md)), `os.lazy.mqueue.v1` (message queues by
name, [message-queues.md](message-queues.md)), `os.lazy.sysvipc.v1` (System V
memory, queues and semaphores by number, [sysv-ipc.md](sysv-ipc.md)) and
`os.lazy.fswatch.v1` (being told of changes to files,
[file-watches.md](file-watches.md)).

**Key files**

| Path | Role |
|---|---|
| `idl/vfs.midl`, `idl/identity.midl`, `idl/process.midl` | The interfaces; client and server code are generated |
| `kernel/src/ipc/kernel_services.rs` | The list of services, their registration at boot, the request a generated `dispatch` reads |
| `kernel/src/ipc/kernel_services/vfs.rs` | The methods: a path resolved, then one `fs::abi_*` call |
| `kernel/src/ipc/kernel_services/vfs/fifo.rs` | The FIFO methods: descriptors in the caller's own table, and no method waits |
| `kernel/src/ipc/kernel_services/identity.rs` | The methods: one `credentials::change_ids` call each |
| `kernel/src/ipc/kernel_services/process.rs` | The methods, and what a caller may be told |
| `kernel/src/ipc/kernel_services/memory.rs`, `idl/memory.midl` | The methods: one `mem::locking` call each |
| `kernel/src/ipc/kernel_services/shm.rs`, `idl/shm.midl` | The same for the files of `/dev/shm` |
| `kernel/src/ipc/kernel_services/mqueue.rs`, `idl/mqueue.midl` | POSIX message queues: one `ipc::mqueue` call each |
| `kernel/src/ipc/kernel_services/sysvipc.rs`, `idl/sysvipc.midl` | System V IPC: one `ipc::sysv` call each |
| `kernel/src/ipc/kernel_services/signal.rs`, `idl/signal.midl` | Sending, holding back and taking signals: one `task::signal` call each |
| `kernel/src/ipc/kernel_services/vfs/xattr.rs` | The extended-attribute methods: one `fs::abi_*_xattr` call each |
| `kernel/src/ipc/kernel_services/vfs/copy.rs` | `CopyRange`: one `fs::copy` call |
| `kernel/src/ipc/kernel_services/fswatch.rs`, `idl/fswatch.midl` | File watches: a descriptor in the caller's own table, and one `fs::watch` call each |
| `kernel/src/ipc/channels/served.rs` | A channel whose far side is a kernel function |
| `kernel/src/tests/ipc_channel_suite/served.rs` | The channel's tests and soak |
| `kernel/src/tests/ext2_suite/data_fds/{symlinks,fifos,xattrs}/service.rs` | The interface's tests |

## Why not a service

New things a program can do on LazyOS are Messenger calls, or can be reached by
one. For most that means a service. Files are different: a service that opened,
linked or resolved paths for others would do it with its own rights, and would
have to work out for every request what the caller may do. That is the classic
way to be tricked into using rights the caller lacks, and symbolic links make it
easier: the check and the use can be made to see different files.

A kernel service has no rights of its own. Its function runs in the calling
task, so the VFS sees the caller's user, groups and confined label exactly as
it does for the Linux call beside it, and both go through the same functions.

## What a call does

1. The call is an ordinary one: the parcel is validated, the ACL and the label
   policy judge `(interface, method)`, and the verdict is audited.
2. The channel's service side carries a function instead of an inbox. It runs
   at once, with no lock held. It may wait (a user-space filesystem can be
   asked), like the Linux call.
3. The reply is left in the caller's transaction, already ended. `await_reply`,
   the completion queue, the cap on uncollected replies and their quota charge
   are those of every call. The caller must have room for 20 KiB before the
   service runs, and no reply is longer: it is what every client library
   receives. `CallBegin` therefore returns after the work is
   done: the call is not asynchronous, and a deadline does not cut it short.

A one-way message and a message with objects are refused. A refusal by the
service is the standard error field with a Linux errno.

## Rules

* **A handle is worth nothing by itself.** Whoever calls acts as themselves, so
  passing a handle on, or calling through one that another user resolved, gives
  no more than resolving the name does.
* **A handler never decides who may do what.** It calls what the Linux call
  calls. A check that only one of the two makes is a bug. In
  `os.lazy.process.v1` what a caller may be told is decided in the service's
  own functions, because `/proc` is written from those same functions.
* **`Resolve` and `Connect` both work.** `Connect` makes a private channel the
  kernel serves too, charged to the client and freed when the client closes it.
  Closing a resolved handle ends nothing for others.
* **A task that serves a disk gets `EAGAIN`** while another task waits in a
  filesystem, as from the native file calls: it could be waiting for itself.
* **Labels.** An app needs the interface in its manifest. A confined label also
  has its file rules asked about every path. Developer tools may call
  `os.lazy.vfs.v1` (`tools/devtool/reviewed_interfaces.txt`), which opens nothing
  their file calls do not, and `os.lazy.process.v1`, which tells what `/proc`
  does and changes how the caller's own threads are scheduled, and are denied `os.lazy.identity.v1`
  (`devtool::DENY`).

## Adding one

Write the `.midl`, generate, implement the generated `Server` trait in
`kernel/src/ipc/kernel_services/`, add a row to `SERVICES`, and class the
interface for developer tools. Do this only for work that must have the caller's
identity in the kernel; anything else is a service task.
