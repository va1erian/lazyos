# FIFOs (named pipes)

**What it is.** A pipe with a name in a filesystem. `mkfifo` makes the name; the
programs that open it get the two ends of one pipe. Linux programs use
`mkfifo`, `mknod`, `open`, `read` and `write`; native programs use the FIFO
methods of `os.lazy.vfs.v1` ([kernel-services.md](kernel-services.md)).

**Key files**

| Path | Role |
|---|---|
| `kernel/src/ipc/fifo.rs` | The open FIFOs, what an open waits for, one open file description |
| `kernel/src/ipc/pipe.rs`, `pipe/ring.rs` | The ring behind it, shared with `pipe(2)` |
| `kernel/src/fs/vfs/fifo.rs` | Making one, and opening its node with the access checks |
| `kernel/src/process/linux/fifos.rs` | `mknod`, and `open` of a FIFO |
| `idl/vfs.midl`, `kernel/src/ipc/kernel_services/vfs/fifo.rs` | The Messenger methods |
| `libs/ext2fs/src/{links,handle}.rs`, `kernel/src/fs/ramfs/fifo.rs` | The node on ext2 and on the ramfs |
| `kernel/src/tests/ext2_suite/data_fds/fifos/` | The tests |

## The rules

1. **Only the node is stored.** An ext2 FIFO is ext2's own (`S_IFIFO`, no
   blocks), so Linux and `e2fsck` read the volume. The bytes in flight are in
   kernel memory and go with the last open end, as on Linux.
2. **One file, one pipe.** An open FIFO is known by its filesystem instance and
   its node (inode number and generation), never by its path. Two hard links
   reach one pipe. After an unlink the programs that have it open go on, and a
   new FIFO of the same name, or one that got the same inode number, is another
   pipe.
3. **Access is the file's.** Opening to read needs read permission on the node,
   opening to write needs write, checked on the node that was opened. A confined
   label needs its file rule for the path, `Read` or `Write`, and `Write` on the
   directory to make one, as for a file. A FIFO therefore connects exactly the programs a file there would.
4. **Nothing opens a FIFO by accident.** An open can wait for ever for the other
   side. A user could otherwise stop a service by putting a FIFO where it reads
   a file. So every VFS operation on file contents refuses a FIFO, and with it
   the native file calls and everything in the kernel that reads a file. The one
   way in is `Vfs::open_fifo`, which only Linux `open` and the Messenger method
   call. That method never waits. WASI programs, the desktop and the Explorer open
   none.
5. **Shared directories.** In a sticky world-writable directory, `open` with
   `O_CREAT` refuses (`EACCES`) a FIFO that belongs neither to the caller nor to
   the directory's owner: the caller meant to make a file and would hand its
   data to a stranger. This is Linux's `fs.protected_fifos`, always on.
6. **Hard links** to somebody else's FIFO are refused, as Linux does for every
   special file.
7. **No device nodes.** `mknod` makes regular files and FIFOs. `S_IFCHR` and
   `S_IFBLK` are `EPERM` for everybody, root included: a device here is reached
   through the service that owns it, and a node would be a way round that.
   `S_IFSOCK` is `EPERM` too; sockets get their names from `bind`. A volume that
   holds such nodes shows none of them.

## Opening

| Open for | Other side there | Nobody there | Nobody there, `O_NONBLOCK` |
|---|---|---|---|
| reading | returns | waits for a writer | returns; reads give end of file |
| writing | returns | waits for a reader | `ENXIO` |
| both | returns | returns | returns |

An open counts for the other side as soon as it starts waiting, so a reader and
a writer that arrive together both go on. A writer that came and went while a
reader was being woken still lets that reader through. A signal ends the wait
with `EINTR` and takes the end back.

`O_NONBLOCK` belongs to the open, not to the FIFO: each open has its own, which
`dup` and `fork` share.

A read end that no writer has joined since it was opened does not report
`POLLHUP`, so a server can open first and wait.

A write of at most 4096 bytes (`PIPE_BUF`) goes in whole or not at all, for
`pipe(2)` as well. `POLLOUT` means there is room for one.

`O_PATH` gives a handle with neither end: it waits for nobody, holds no pipe, and
asks only about the node. Every open takes its descriptor first, with such a
handle in it, so a full table refuses before anybody at the other side is let
through. `/proc/self/fd/N` shows the name a FIFO was opened by, also after a
rename.

`fchmod` and `fchown` on a FIFO's descriptor are `EINVAL`, as on a pipe's here:
change the node by its path. `fstat` answers for the node, with a link count of
0 once its last name is gone.

## Through Messenger

`MakeFifo`, `OpenFifo`, `ReadFifo`, `WriteFifo` and `CloseFifo` of
`os.lazy.vfs.v1` are the same functions, judged by the same rules. Kernel
services run inside the caller's own call, so `OpenFifo` puts the descriptor in
the caller's own table and the other methods use only FIFOs found there.
Nothing waits: park on the descriptor in a wait set, then call again. A
program that wants to write before anybody reads opens both ways.

## Limits

An open FIFO is one pipe of 64 KiB, counted with `pipe(2)` in `MAX_PIPES`;
there is no second pool to exhaust. A FIFO nobody has open costs an inode.
