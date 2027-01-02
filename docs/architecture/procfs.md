# Processes seen from outside: `/proc` and `os.lazy.process.v1`

**What it is.** How a program finds out which processes there are and what they
are doing. Native programs ask the kernel through Messenger; Linux programs read
`/proc`. Both are one answer.

**Key files**

| Path | Role |
|---|---|
| `idl/process.midl` | The interface `os.lazy.process.v1` |
| `kernel/src/ipc/kernel_services/process.rs` | The answers, and the only place that decides what a caller is told |
| `kernel/src/task/process/view.rs` | One process or thread, read from the task table under one lock |
| `kernel/src/process/linux/procpid.rs` | `/proc/<pid>` and `/proc/self`: the answer in Linux's words |
| `kernel/src/process/linux/procinfo.rs` | The files about the machine, `/proc/cmdline` and `/proc/sys/kernel` |
| `kernel/src/process/linux/procfs.rs` | The directories, and the mount tables |
| `user/src/messenger/process.rs` | The native client |
| `kernel/src/tests/linux_compat_suite/procs/` | Tests and soak |

## What there is

| File | Messenger | Says |
|---|---|---|
| the numbers in `/proc` | `List` | every process, threads and the kernel itself left out |
| `/proc/<pid>/stat`, `status`, `comm` | `Describe` | state, parent, group, session, threads, nice value, CPU time, ids, name |
| `/proc/<pid>/task/` | `ListThreads` | the threads that still run, and the first one |
| `/proc/<pid>/task/<tid>/...` | `DescribeThread` | the same of one thread |
| none; `sched_getattr` and the calls around it | `GetScheduling`, `SetScheduling` | how a thread shares the processor ([processes.md](processes.md)) |
| `/proc/cmdline`, `/proc/sys/kernel/{pid_max,threads-max,tainted,ostype,osrelease,hostname}` | `System` | the system about itself |

`/proc/self` is the caller's process and `/proc/thread-self` the calling thread.
`mounts` and `mountinfo` are there for the caller's own process only, under
`self` or its number, and so are the links `exe`, `cwd` and `fd/<n>`. Those three
can be read as links (and `exe` executed), not opened, and are not listed.
Nothing under `/proc` can be written.

CPU time ([cpu-time.md](cpu-time.md)) is that of every thread the process had, so it
never falls. After an
`execve` from a thread other than the first, the process is described by that
thread, as it is the one that goes on under the pid. A thread is found under its
process's `task/` only: Linux also answers for `/proc/<tid>`, unlisted.

Values the kernel does not keep are not invented. In `stat`, whose fields go by
position, they are 0: the terminal, the faults, the start time, every memory
size. `status` has no row for them. Memory sizes are in `sysinfo` op 5, which the
system monitor reads.

`/proc/cmdline` is an empty line, because the boot loader passes nothing. What
`/boot/lazyos.cfg` says is settings, and not shown here. `tainted` is 0: no
module can be loaded.

## Who is told what

1. **Anybody sees that a process is there**, its parent, group, session, state,
   threads, nice value and CPU time. Native syscalls 13 and 14 tell every task
   most of that, for `top`. To another user the time is told in whole ticks only. New to other users are the nice value and which
   tasks are threads of which process; neither says what a program works on, so
   both are open.
2. **Ids, and the name a program gave itself, go to its own user.** "Own user" is
   the rule for signals ([identity.md](identity.md), rule 7), so a service that
   lowered itself to a user is not that user's. For anybody else `user` and
   `owner_group` are absent and the name is the kernel's for the task, which
   syscalls 13 and 14 tell everybody: the file name of a program started with
   `spawnv` (desktop apps and services, Linux ones too) or by a shell as a native
   one, a fixed word for a forked task. So which such program another user runs
   is no secret here.
   `/proc` has no way to say "absent" and shows 65534 (`nobody`), as Linux does
   for an id it cannot show.
3. **A confined task sees its own process only**
   ([process-sandbox.md](process-sandbox.md)). Any other pid is `ENOENT`, or
   `ESRCH`, as if it were free. That goes for `/proc` and this interface;
   syscalls 13 and 14 still list every task to it
   ([process-sandbox.md](process-sandbox.md), residual gaps).
4. **Arguments, environment, memory map, open files and the program's path of
   another process are not there at all.** They can carry secrets and
   addresses. `/proc/self/exe`, `cwd` and `fd` remain the caller's own.

## Races

A pid is a slot of the task table and is used again. Each answer is taken under
one hold of the task table, the ids included, so it never mixes two processes, but the next answer may be about a
new process with the same number. A file is written when it is opened: reading it
later, or from the start again, gives the same text, so a program that watches a
process must open the file each time.

A program chooses its own name. In `stat` and `status` a line break or a
backslash in it is escaped, as on Linux; in `stat` the name ends at the *last*
`)`.
