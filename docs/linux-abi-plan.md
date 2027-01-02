# Plan: Linux x86_64 ABI shim on LazyOS

> **Status (2026-09-28): implemented.** Phases L0-L4 below all landed (issues
> #32-#41, #120, #133-#136, #155, #179), and the five success criteria hold:
> the 13 fixtures in `tools/abi/fixtures` pass in CI and BusyBox `sh` runs. The
> shim now also covers `mremap`, epoll/eventfd, `AF_UNIX` stream and seqpacket
> sockets and a writable root: since filesystem F2-F5 (#506, #525) the ABI
> root in the configured layout is the ext2 OS volume itself, with no overlay
> (the copy-up overlay and `/data` exist only in the `legacy` fallback layout,
> `kernel/src/fs/mounts.rs`). The sections below are kept as the
> design record; the current state of the code is described in
> [`architecture/processes.md`](architecture/processes.md),
> [`architecture/arch.md`](architecture/arch.md) and
> [`architecture/virtual-memory.md`](architecture/virtual-memory.md). One
> design point changed during implementation: the entry stub does **not** use
> `swapgs`/per-CPU GS state; it switches to the task's kernel stack through a
> global updated on every context switch (see `arch.md`, "Linux entry
> decisions"). Remaining gaps are listed in the processes page.

> **Round 3 (2026-10-03): real CLI software.** Unmodified upstream programs
> now run: `dash` 0.5.12, `lua` 5.4.7, `sqlite3` 3.46.1, `jq` 1.7.1 and
> ripgrep 14.1.1, built from pinned, hash-checked sources by
> `tools/linuxapps/build.py` (zig for C, the musl target for Rust) and placed
> in `/system/bin` by `LAZYOS_LINUXAPPS=1` (`run_demo.py --linuxapps`, or the
> launcher's checkbox). The bench runs each as a row (`dash`, `lua`, ...), plus
> a `compat` fixture for the calls below. What changed in the shim:
>
> * **futex**: `REQUEUE`, `CMP_REQUEUE`, `WAKE_OP` and the bitset ops are real;
>   wait timeouts are honoured (relative for `WAIT`, absolute on
>   `CLOCK_MONOTONIC`/`CLOCK_REALTIME` for `WAIT_BITSET`); waiters are keyed by
>   address space and address (a word of shared memory by its file and offset, or its frame); the PI family and `FUTEX_FD` answer `ENOSYS`
>   instead of a silent 0 (`process/linux/futex.rs`, `futex_queue.rs`).
> * **processes**: `wait4` honours its pid argument (one child, any, own group,
>   `-pgid`) and reports `WIFSIGNALED`/`WCOREDUMP`; `waitid`; `vfork` (as a
>   copy-on-write fork); `clone` refuses unknown flags, does process-style
>   clones, writes `pid_t`-sized tids, and implements `CLONE_FILES`/`CLONE_FS`;
>   `getpid` of a thread is
>   its group leader; `/proc/self/exe` names the running program.
> * **signals**: `SA_RESTART` restarts interrupted transfers, waits and lock
>   calls; `pause`; `ppoll`/`pselect6`/`epoll_pwait` install their mask like
>   `sigsuspend`. **Per-thread signals** (issue #772): the blocked mask and the
>   alternate stack belong to a thread (a new thread inherits its creator's
>   mask, `fork` the calling thread's, `execve` keeps it), `tkill`/`tgkill`,
>   `SIGPIPE` and faults queue on the thread's own pending set and run the
>   handler on that thread alone (waking only it), `kill`/`SIGCHLD`/the
>   terminal's signals wait in the process's shared set and go to one thread
>   that does not block them (the target first), dispositions stay per process
>   and a fatal default ends the whole group; `rt_sigpending` reports the
>   union. This is what a JavaScriptCore-style stop-the-world needs (the
>   `threadsig` fixture; `compat_threadsig_*` kernel tests).
> * **terminals**: a real line discipline (`kernel/src/tty/`) with
>   `TCGETS`/`TCSETS*`, canonical editing and echo, `VMIN`/`VTIME`, `ISIG`
>   to the foreground group (`TIOCSPGRP`), window size; pseudo-terminals
>   (`/dev/ptmx`, `/dev/pts/N`, `TIOCGPTN`/`TIOCSPTLCK`/`TIOCSCTTY`), which the
>   desktop Terminal now hosts its shell on. Pipes are not reported as
>   terminals.
> * **new syscalls**: `select`, `pselect6`, `ppoll`, `sched_yield`,
>   `sched_getparam`/`getscheduler`/`get_priority_*`, `flock` and `fcntl`
>   record locks (`F_GETLK`/`F_SETLK`/`F_SETLKW`, OFD forms), `sendmsg`/
>   `recvmsg` (`SCM_RIGHTS` since round 4), `MSG_PEEK`/`MSG_DONTWAIT`/`MSG_WAITALL`,
>   `getrlimit`/`setrlimit`/`prlimit64` (the real limits; only no-op changes
>   accepted), `sysinfo`, `times`, `getrusage`, `getgroups`/`setgroups`,
>   `readlinkat`, `faccessat`/`faccessat2`, `dup3`, `renameat2`
>   (`RENAME_NOREPLACE`), `epoll_create`, `eventfd`, `getcpu`; `symlink`/
>   `symlinkat` make symbolic links on ext2 and the ramfs (below); `link`/
>   `linkat` make hard links since issue #871 (below); `mknod`/`mknodat` make
>   regular files and FIFOs, never device nodes (below).
> * **no more silent stubs**: `madvise` (`DONTNEED` really zero-fills, unknown
>   advice is `EINVAL`), `prctl` (names, dumpable, no-new-privs; the rest
>   `EINVAL`), `set_robust_list` (walked at thread exit: owner-died + wake),
>   `reboot` (`EPERM`: only `init` stops the machine).
> * **files**: fabricated `/etc` (`passwd` and `group` from the account file
>   without secrets, `hosts`, `resolv.conf` naming QEMU's `10.0.2.3`,
>   `hostname`, `os-release`, `shells`), more `/proc` (`cpuinfo`, `meminfo`,
>   `uptime`, `loadavg`, `stat`, `version`, `filesystems`, `self/stat`,
>   `self/status`, `self/comm`, `self/fd/N` links), `/dev/zero`/`/dev/full`
>   behave, `/dev/random`/`/dev/urandom` exist; `readlink` of a plain file is
>   `EINVAL` (what `realpath` needs).
>
> Still missing, by how much software it blocks:
> `timerfd`/`signalfd`; `SIGTTIN`/`SIGTTOU`
> job-control stops; record locks
> are not dropped when *one* descriptor of the file closes (only at unlock or
> exit); memfd seals (`F_ADD_SEALS`). The kernel test suite for all of this is
> `kernel/src/tests/linux_compat_suite/`.
>
> **Round 4 (issue #771): descriptor passing and shared memory**, the two
> facilities a multi-process program (WebKit2's IPC, Chromium, Wayland
> clients, D-Bus) hands buffers between processes with:
>
> * **`SCM_RIGHTS`** over `AF_UNIX` stream and seqpacket sockets
>   (`process/linux/scm.rs`, `ipc/pipe/rights.rs`). `sendmsg` clones the
>   listed descriptors (at most `SCM_MAX_FD` = 253 a message, `EINVAL`
>   beyond; `EBADF` for a closed one) into the socket's queue beside the
>   message's bytes, so the sender may close its own copies at once.
>   `recvmsg` installs them in the receiver's table when it consumes the
>   message (lowest free numbers; `MSG_CMSG_CLOEXEC` sets `FD_CLOEXEC`); ones
>   that do not fit the control buffer or the table are closed and
>   `MSG_CTRUNC` is set. A stream read never mixes bytes of a message with
>   descriptors and one without (it stops before such a message, or at its
>   end), `read`/`recv`/a `recvmsg` with no control buffer
>   consume and close them, `MSG_PEEK` hands out duplicates and leaves them
>   queued. A message nobody received is dropped, closing its descriptors,
>   when the receiving end's last descriptor closes or its owner exits.
>   Descriptors in flight count against the sender's `Fds` quota and a global
>   ceiling of four descriptor tables (`ETOOMANYREFS`). `SCM_CREDENTIALS` is
>   still `EOPNOTSUPP` and any other control message `EINVAL`; a message with
>   no data bytes carries nothing on a stream (as on Linux) and is a datagram
>   of its own on a seqpacket socket; any descriptor kind may travel (a
>   Messenger endpoint watch is a pollable view with no authority, see
>   `process/linux/scm.rs`); a socket sent
>   through itself is not reclaimed once both ends close (Linux needs its
>   garbage collector for that cycle). A send that would close a loop through
>   the sockets it carries is refused with `ETOOMANYREFS` instead of leaking
>   (`ipc/pipe/reach.rs`, an exact reachability check: a pair that carries
>   descriptors leading elsewhere travels, as WebKit's new connections do,
>   issue #865): that includes an **epoll instance, which never travels** (it
>   watches descriptors, so it is a node of every cycle it is in; Linux
>   accepts it and garbage-collects), and a listener whose pending
>   connections lead back to the pair it is sent through. A deviation from
>   Linux; no program in the bench sends either.
> * **`memfd_create`** (319, `MFD_CLOEXEC`; `MFD_ALLOW_SEALING` is accepted
>   but there are no seals): a sparse file in page frames of its own
>   (`mem/memfd.rs`), not the scratch ramfs, whose `Vec<u8>` file data cannot
>   be mapped into a second address space. `read`/`write`/`pread64`/`pwrite64`/
>   `lseek`/`ftruncate`/`fstat`/`dup`, `/proc/self/fd/N` reads
>   `/memfd:<name> (deleted)`. Pages are charged once, to the creating uid's
>   `UserMemory` quota and to a global budget of `limit.scratch_max` bytes
>   (`ENOSPC`/`EFBIG`), when first written or mapped.
> * **`mmap(MAP_SHARED)`** of a memfd, and `MAP_SHARED | MAP_ANONYMOUS`
>   (`process/linux/mmapfile.rs`): mapped eagerly, the same frames in every
>   mapper (`Kind::Shared` leaves), kept shared by `fork`, usable with
>   `mprotect`, `munmap` and `MAP_FIXED`. A `MAP_PRIVATE` memfd mapping is a
>   copy-on-write view. Limits: a `PROT_NONE` shared mapping is `EINVAL`,
>   `mremap` can shrink or move but not grow one, `MADV_DONTNEED` leaves it
>   alone, truncating a memfd smaller does not `SIGBUS` a process that still
>   maps the cut pages (they stay valid until unmapped), and `MAP_SHARED` of a
>   regular file is still `ENODEV` rather than silently private.
>
> Evidence: `kernel/src/tests/linux_compat_suite/{scmrights,memfd}.rs` (with
> soaks that check descriptors, pipes, frames and quota against their
> baselines) and the `scmrights` fixture (`ABI:scmrights:PASS`).
>
> **Round 5 (WebKit W4): what the WebKit IPC needed on top of that.** Found
> by running the port's three processes (`docs/webkit-port-plan.md` W4):
>
> * `sendmsg` and `writev` of several segments on an `AF_UNIX`
>   `SOCK_SEQPACKET` socket send **one record**, built from the segments
>   (WebKit sends a header and a body). A scattered datagram on `AF_INET`
>   is still refused. (`io::send_gathered`; `compat_msg_seqpacket_gathers_one_record`
>   and its soak.)
> * `recvmsg`/`recvfrom` accept `MSG_NOSIGNAL` (ignored, as on Linux).
>   (`compat_msg_bad_flags`.)
> * `fadvise64` (221) answers `ENOSYS`, harmless.
>
> **Issue #535, gaps 7 and 1.** File-backed `mmap` (`MAP_PRIVATE` copy-on-write
> and `MAP_SHARED` coherent with `read`/`write`, written back at `msync`,
> `munmap`, exit, `fsync` and the flusher; `msync` is syscall 26) and dynamic
> linking: `PT_INTERP` is honoured, so a dynamically linked musl program,
> `dlopen`, shared-library TLS and threads run on `ld-musl-x86_64.so.1`
> (`/lib/<name>` is served from `/system/lib`). The bench rows are `filemap`
> and `dynlink` (`tools/abi/dynlink.py`, `LAZYOS_DYNLINK=1`).
>
> **Issue #535, gap 6 (hard links half): issue #871.** `link`/`linkat` make a
> second name on ext2 and the ramfs (`EXDEV` across mounts, `EPERM` for a
> directory or a filesystem without links, `EMLINK` at ext2's 32000,
> `fs.protected_hardlinks`), `st_nlink` is the filesystem's count, and an open
> file is known by its inode, so its names share one page cache and one set of
> locks, and unlinking one of several names parks nothing. `linkat` takes
> `AT_SYMLINK_FOLLOW` and answers `AT_EMPTY_PATH` `ENOENT`. The bench row is `hardlink`; the design is in
> [`architecture/filesystem.md`](architecture/filesystem.md) ("Hard links").

> **POSIX shared memory.** `/dev/shm` is a ramfs of its own, so `shm_open` and
> `shm_unlink` of a C library work, and `os.lazy.shm.v1` reaches the same
> objects through Messenger:
> [`architecture/shared-memory.md`](architecture/shared-memory.md).

> **Memory locking.** `mlock`, `mlock2`, `munlock`, `mlockall`, `munlockall`,
> `MAP_LOCKED` and `mincore` work, and so does `os.lazy.memory.v1` for native
> programs: [`architecture/virtual-memory.md`](architecture/virtual-memory.md).

> **POSIX message queues.** `mq_open` to `mq_getsetattr` (240 to 245) are
> supported, and `os.lazy.mqueue.v1` reaches the same queues through Messenger:
> [`architecture/message-queues.md`](architecture/message-queues.md). Gaps:
> `mq_notify` with `SIGEV_THREAD`, which a C library does through a netlink
> socket, and the `mqueue` filesystem that lists queues as files.

> **System V IPC.** `shmget` to `shmdt`, `semget` to `semtimedop` and `msgget` to
> `msgctl` (29 to 31, 64 to 71, 220) are supported, with `SEM_UNDO`,
> `/proc/sysvipc` and the limits in `/proc/sys/kernel`, and
> `os.lazy.sysvipc.v1` reaches the same objects through Messenger:
> [`architecture/sysv-ipc.md`](architecture/sysv-ipc.md) (also what is missing).

> **Queued signals.** `rt_sigqueueinfo` and `rt_tgsigqueueinfo` (129, 297)
> send a signal with a word, real-time signals wait as often as they were sent,
> and `rt_sigtimedwait` (128) takes one without a handler.
> `os.lazy.signal.v1` gives the same through Messenger:
> [`architecture/wait-signals.md`](architecture/wait-signals.md). The kernel says who
> sent a signal, whatever the sender claims.

> **Stop and continue.** `wait4(WUNTRACED, WCONTINUED)` and `waitid(WSTOPPED,
> WCONTINUED)` report children that stop and go on, `SIGCHLD` says which child and
> what became of it, and a sleep that is stopped goes on afterwards.
> `WaitChild` of `os.lazy.process.v1` is the same through Messenger:
> [`architecture/wait-signals.md`](architecture/wait-signals.md).

> **Processor time.** `CLOCK_PROCESS_CPUTIME_ID`, `CLOCK_THREAD_CPUTIME_ID` and
> the ids of `clock_getcpuclockid` and `pthread_getcpuclockid` show it in
> nanoseconds, `times`, `getrusage`, `wait4` and `waitid` split it into the
> program's and the kernel's and give a parent that of its children, and
> `timer_create` takes the clocks of the caller's own process and threads.
> `Describe` of `os.lazy.process.v1` tells the same. A clock id that names nothing
> is `EINVAL`, where it used to be the wall clock. Nobody can sleep on processor
> time (`EOPNOTSUPP`), and another user's is told in whole ticks
> ([`architecture/cpu-time.md`](architecture/cpu-time.md)).
>
> **Copies inside the kernel.** `copy_file_range` (326) copies between regular
> files and memfds, also of different filesystems, and `sendfile` takes files at
> both ends and an offset; `CopyRange` of `os.lazy.vfs.v1` is the same through
> Messenger: [`architecture/filesystem.md`](architecture/filesystem.md). `splice`,
> `tee` and `vmsplice` are missing, and so is `sendfile` to a network socket
> (`EINVAL`, which makes programs copy by themselves).

> **File watches.** `inotify_init` to `inotify_rm_watch` and `inotify_init1`
> (253 to 255, 294) are supported, and `os.lazy.fswatch.v1` gives the same
> through Messenger:
> [`architecture/file-watches.md`](architecture/file-watches.md) (also what is
> missing).

> **`sched_setattr`/`sched_getattr` (314, 315): supported (W2).** The plain
> policies (`SCHED_OTHER`, `SCHED_BATCH`, `SCHED_IDLE`) with a nice value are
> accepted, kept per thread, read back by `sched_getattr` and
> `sched_getscheduler` (with `SCHED_RESET_ON_FORK`), inherited by `clone`/
> `fork`, and mapped onto the stride scheduler's per-task weight
> (`task/nice.rs`; `SCHED_IDLE` weighs the least; a task the CPU guard has
> demoted gets the weight when its window ends). The decision and both stores
> are one step under the task-table lock (`task::sched_update`). As on Linux
> with `RLIMIT_NICE` 0, lowering a nice value, leaving `SCHED_IDLE`, clearing
> `reset_on_fork` and touching another user's task need privilege
> (`CAP_SYS_ADMIN` stands in for `CAP_SYS_NICE`); so does touching a task of
> another *process*, even of the caller's own uid (a native service shares the
> uid of a session). `pid` is a thread id checked on all 64 bits (`EINVAL` above
> `INT_MAX`, `ESRCH` for an empty slot). `SCHED_FIFO`/`SCHED_RR`/
> `SCHED_DEADLINE` are `EPERM` without privilege and `EINVAL` with it (there is
> no such policy to give), the utilization-clamp flags are `EOPNOTSUPP`, a bad
> flag word is `EINVAL` and a `sched_attr` that is too small or has unknown
> non-zero tail bytes is `E2BIG` (Linux's size handshake). The rest
> of the family is there too, by the same rules: `sched_setscheduler`,
> `sched_setparam`, `setpriority`, `getpriority` (140 to 144),
> `sched_rr_get_interval` and `sched_setaffinity`, and so are `GetScheduling`
> and `SetScheduling` of `os.lazy.process.v1`
> ([`architecture/processes.md`](architecture/processes.md)). musl refuses
> `sched_setscheduler` and its like in the library (`ENOSYS`), so programs
> linked with it reach them through `pthread_setschedparam` and raw calls
> only. `SCHED_IDLE` ignores the
> attr's nice value and keeps the task's own, as Linux does.
> Tests:
> `compat_schedattr_*` (a two-thread soak, the same-process rule, dead slots,
> odd pids, the guard-demotion case) and `compat_sched_*`.
>
> **JIT-style executable memory: supported (#773).** `mmap` with `PROT_EXEC`,
> W^X flips with `mprotect` (RW -> RX -> RW, with another thread executing the
> page), RWX, `mremap` and `fork` keeping the rights, `SIGSEGV` with
> `SEGV_ACCERR` for a fetch from NX or a store to RX, and NX by default for the
> stack and heap are tested (`execmem_*` in the compat suite, the `jitmem`
> fixture) and described, with the single-CPU TLB assumption, in
> [`architecture/virtual-memory.md`](architecture/virtual-memory.md#executable-memory-jit-style-wx).
> `mprotect` answers `EINVAL` for a `prot` with a bit beyond read, write and
> exec whatever the length. A fatal fault's report (`user: code at <rip>`)
> reads the code bytes without demand paging (`user_ptr::try_copy_resident`).
> Follow-ups: CPUID advertised AVX although the kernel enabled no OSXSAVE/XCR0,
> so any guest that trusted `CPUID.1:ECX` bit 28 alone took `#UD` (JSC was
> patched around it; issue #822 enables AVX state in the kernel, see
> [`architecture/arch.md`](architecture/arch.md)), and a 2 GiB typed
> array that exhausts the frame allocator ends in `SIGSEGV` in the fault path
> instead of failing the allocation (Linux would OOM-kill; issue #823).

**Goal:** run ordinary, prebuilt **`x86_64-unknown-linux-musl` static binaries**
(including Rust programs that link `std`) on LazyOS, by implementing enough of
the Linux x86_64 ABI that musl's startup and `std`'s runtime are satisfied — no
changes to Rust's sources. See `docs/rust-std.md` (Route B) for why this route
was chosen over a native `std` port.

**Success criteria (in order):**
1. A static musl binary prints and exits.
2. `Vec`/`String`/`Box`/`HashMap` and `format!` work (allocator + randomness).
3. `std::fs` reads a file from the FAT volume; `Instant`/`SystemTime` work.
4. `std::thread::spawn` + `Mutex`/`Condvar` work (clone + futex).
5. (Stretch) `std::process::Command` (fork/execve/wait4).

## Why this is not just "more syscalls"

Two things are structural, not incremental:

- **Entry uses `syscall`/`sysret`, not `int 0x80`.** x86_64 musl issues
  `syscall`; args in `rdi,rsi,rdx,r10,r8,r9`, number in `rax`, result in `rax`.
  This needs MSRs (`IA32_LSTAR`, `IA32_STAR`, `IA32_FMASK`) and a kernel-stack
  switch on entry (a kernel stack for the task, see `architecture/arch.md`, "Linux entry decisions"), since `syscall` does not
  switch stacks.
- **GDT selector layout must match `syscall`/`sysret`.** `SYSCALL` loads
  `CS = STAR[47:32]`, `SS = CS+8`; `SYSRET` loads `CS = STAR[63:48]+16`,
  `SS = STAR[63:48]+8`. With `kcode=0x08`, `kdata=0x10`, this forces **user
  data at 0x18 and user code at 0x20** (data *before* code) — the opposite of
  LazyOS's current order. The GDT must be reordered for the Linux path (our
  native `int 0x80` path can keep its own layout, or be moved onto the same one).

## Architectural changes to LazyOS

1. **Real virtual memory.** Replace the fixed code/heap/stack regions with an
   address-space object that supports *anonymous and file* mappings plus
   `brk`, `mmap`, `mprotect`, `munmap`, `mremap`. This is the biggest piece.
2. **Blocked task state.** `futex`/`nanosleep`/`clone`/`wait4` need tasks that
   sleep and are woken, not the current "spin + timer preemption".
3. **Process/thread model.** Threads share an address space (`CLONE_VM`), have
   their own stacks and TLS; processes are separate address spaces.
4. **Linux process bootstrap.** Build the Linux start stack (argc/argv/envp/auxv)
   and load a static ELF (segments + `PT_TLS`), passing `AT_PHDR`/`AT_ENTRY`.
   Static musl initialises TLS itself from `PT_TLS` + `mmap` + `arch_prctl`.
5. **Two program kinds.** Keep the native LazyOS ABI (used by the services and
   `/system/bin/hello`; the native shell was retired in issue #254 in favour of BusyBox
   `sh`, which runs those programs through `execve`, see
   `docs/architecture/processes.md`); add a
   "linux" kind with the `syscall` gate and Linux syscall table. The
   multiplexer can host one of each.

## Phases

### L0 — Boot a static "hello world" (the proving ground)
Deliverables: `syscall`/`sysret` gate (MSR setup, per-task kernel stack through a
global updated on every context switch); Linux ELF loader (reuse `process::load_image`, add start stack);
minimal VM (anonymous `mmap`, `brk`, `munmap`, `mprotect`); syscall dispatch.

Syscalls: `write`(1) `exit`(60) `exit_group`(231) `brk`(12) `mmap`(9)
`munmap`(11) `mprotect`(10) `arch_prctl`(158) `set_tid_address`(218)
`set_robust_list`(273) `getrandom`(318) `clock_gettime`(228)
`rt_sigaction`(13) `rt_sigprocmask`(14) `sigaltstack`(131) `sched_getaffinity`(204)
`getpid`(39) `gettid`(186) `uname`(63) `getcwd`(79) `rseq`(334 → `ENOSYS`).

Acceptance: a musl `println!("hello")` binary prints over the serial/console.

### L1 — `std` core: alloc, HashMap, formatting
Confirm `Vec`/`String`/`format!`/`Box` allocate via `mmap`/`brk`, and that
`getrandom` seeds `HashMap`. Syscalls: none new beyond L0 (mostly validating
the memory subsystem under musl's allocator).

### L2 — Filesystem and time
Syscalls: `openat`(257) `close`(3) `read`(0) `write`(1) `lseek`(8)
`newfstatat`(262)/`fstat`(5) `readv`(19)/`writev`(20) `getdents64`(217)
`readlink`(89) `access`(21) `fcntl`(72) `ioctl`(16) `dup`(32)/`dup2`(33)
`getcwd`(79) `clock_getres`(229) `nanosleep`(35). Map fds 0/1/2 to the task's
terminal; map `open`/`read`/`getdents` onto the FAT reader (read-only first).

In the configured layout the ABI sees the real tree: every ext2 mount is
VFS-backed (`fs::abi_persistent`: in-place I/O, `pread64`/`pwrite64`,
truncate, `fsync`, `statfs`, POSIX unlink-while-open), writes persist, and the
`persist` fixture proves a file survives a reboot; see
[architecture/filesystem.md](architecture/filesystem.md). Symbolic links work
on ext2 and the ramfs, with stricter rules than Linux's on whose links root and
the services follow; see [architecture/symlinks.md](architecture/symlinks.md).
FIFOs (`mkfifo`) work on the same two filesystems; `mknod` of a device is
`EPERM` for everybody, root included, because devices are reached through the
services that own them: [architecture/fifos.md](architecture/fifos.md).
Extended attributes (`setxattr` and its eleven siblings) are kept on them as
well, with Linux's rules; access lists (`system.posix_acl_access`) are refused
because nothing would enforce them:
[architecture/xattrs.md](architecture/xattrs.md).

Real, effective and saved ids work as on Linux for a program that has the
capability to change them, except that `execve` keeps only the effective one; see
[architecture/identity.md](architecture/identity.md).

`/proc` has every process (`stat`, `status`, `comm`, `task/<tid>`), `cmdline` and
the system's own values in `sys/kernel`. Another user's process shows neither
its ids nor the name it gave itself; see
[architecture/procfs.md](architecture/procfs.md).

### L3 — Threads and synchronization
Syscalls: `clone`(56) `futex`(202, at least `WAIT`/`WAKE`/`REQUEUE`/`CMP_REQUEUE`)
`sched_yield`(24) `set_tid_address`(218) `set_robust_list`(273) `madvise`(28)
`mremap`(25). Add per-thread stacks and TLS (`CLONE_SETTLS` →
`CLONE_CHILD_CLEARTID`). Accept `Mutex`, `Condvar`, `thread::spawn`.

### L4 — Processes and signals (stretch)
`fork`(57)/`clone` with process flags, `execve`(59), `wait4`(61), `kill`(62),
real `rt_sigaction` + `rt_sigreturn`(15) delivery, `pipe2`(293). Enables
`std::process::Command` and shell pipelines.

## Bootstrap details (the fiddly bits)

- **Start stack:** `rsp` → `argc`, `argv[]`, NULL, `envp[]`, NULL, `auxv[]`
  (pairs of u64). Strings live above. Provide at least: `AT_PHDR`, `AT_PHENT`,
  `AT_PHNUM`, `AT_PAGESZ=4096`, `AT_BASE=0`, `AT_ENTRY`, `AT_RANDOM` (16 bytes),
  `AT_HWCAP`, `AT_CLKTCK=100`, `AT_UID`/`AT_EUID`/`AT_GID`/`AT_EGID`, and
  `AT_SYSINFO_EHDR=0` (no vDSO; musl falls back to raw syscalls for time).
- **TLS:** no kernel TLS work is required for *static* musl — it mmaps the TLS
  block, builds the TCB, and calls `arch_prctl(ARCH_SET_FS, tp)`. We only need
  a working `arch_prctl` and correct `AT_PHDR`. (Threads later reuse this via
  `CLONE_SETTLS`.)
- **`stat`/`statx` layouts** must match x86_64 exactly, or `std::fs` breaks.
- **`ERESTARTSYS`/`EINTR`:** blocking syscalls must return restartable errors
  like the kernel does, or musl misbehaves on signals.
- **Kernel stack on entry:** `syscall` does not switch stacks; the entry stub
  loads the task's kernel stack from a global the context switch updates (no
  `swapgs`).

## Testing strategy

- **Host build:** `cargo build --target x86_64-unknown-linux-musl --release`
  (musl static, no dynamic loader needed). For the fastest signal, start with a
  tiny C program (`gcc -static`) that prints, then move to Rust `std`.
- **Fixtures** live in a new `user-linux/` crate (or a `fixtures/` dir) and are
  added to the disk image in `build.rs` like `/system/bin/hello`.
- **LazyOS launcher:** reuse `process::spawn` but tag the task as Linux-ABI; run
  it in a multiplexer window.
- **Verification:** serial lines + `tools/screenshot/qemu_session.py`, as with
  every other feature; CI keeps a Linux-binary smoke test.

## Risks

| Risk | Mitigation |
|---|---|
| VM subsystem is a large refactor | Land `mmap`/`brk` with a simple VMA list first; file mappings can start read-only |
| `syscall`/`sysret` bring-up is delicate | Prove with a hand-written asm test returning a constant before wiring musl |
| SIGSEGV handler at startup (stack-overflow reporting) | Store handlers and never deliver initially; document it |
| musl version drift | Pin a musl/std version in the fixture; ABI is stable and documented |
| Two ABI families in one kernel | Isolate per task kind (`Native` vs `Linux`); share VM/scheduler |

## Effort

- **L0:** the bulk (VM + `syscall` gate + bootstrap). Days–weeks.
- **L1:** small (validation).
- **L2:** medium (fd layer over FAT + stat layout).
- **L3:** medium–large (futex + clone + TLS threads).
- **L4:** large (processes/signals), optional.

## Smallest first step

Implement **`mmap`/`brk` with a blocked-task state**, then the **`syscall`
gate**, then the **start stack**, and boot a static `hello world`. Everything
else is incremental on top of that spine.
