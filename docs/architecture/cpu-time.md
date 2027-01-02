# Processor time

How long a task ran, and how much of that in the kernel: `kernel/src/task/cputime.rs`.

## How it is counted

Nothing is sampled. A CPU notes the cycle count when it switches to a task, and what
has passed since is that task's when it goes on to another. A task that halts
inside the kernel because it has nothing to do (`task::nap`) is not running
meanwhile, and the idle context is nobody.

The kernel's part is the time inside system calls. Every call's stretches with
interrupts off are measured already, for the latency report (`latency::irqoff`), and
their sum is what is counted. The rest is the program's, with the interrupts and the
page faults that came meanwhile.

Beside it the scheduler counts whole 10 ms ticks per task, as before: its shares, the
guard against programs that hog the processor and a user's quota live by those.
`ProcessInfo.cpu_ticks`, native syscalls 13 and 14 and `PERF:CPU` show them. Without
a calibrated cycle counter the ticks are all there is, and the exact time is made
from them.

Time that the host of a virtual machine takes from it counts as the running task's.

## Whose it is

- A thread's time is its own. When its slot is freed it goes to the process, so a
  process's never falls. An `execve` keeps it, a `fork` starts at 0.
- A process's time, and that of the children it has itself collected, is added to its
  parent's **children** time when the parent waits for it. Until then nobody has it,
  and a child that is never waited for (its parent ended first) is not counted.

## Where it shows

| Linux | Messenger (`os.lazy.process.v1`) | What |
|---|---|---|
| `CLOCK_PROCESS_CPUTIME_ID`, `clock_getcpuclockid` | `Describe`: `time` | a process's, user and system together |
| `CLOCK_THREAD_CPUTIME_ID`, `pthread_getcpuclockid` | `DescribeThread`: `time` | a thread's; by clock only of the caller's own process |
| `times`, `getrusage`, `utime`/`stime` in `/proc/<pid>/stat` | `Describe`: `time` | split |
| `times`, `getrusage(RUSAGE_CHILDREN)`, `cutime`/`cstime` | `Describe`: `children_time` | the children's |
| the `rusage` of `wait4` and `waitid` | `WaitChild`: `time` | one child's |
| `timer_create` on these clocks | none | a signal after so much of it |

**Who may know.** As `/proc`: anybody sees any process's time, a confined task its own
only. To another user it is told in whole ticks, because what a program works on can
be read off how long it takes. The one exception is a parent: a wait tells it exactly what
its own child ran for, whoever the child ran as, as on Linux. The sum over its children is told exactly to the
parent alone.

## Timers

A timer on processor time holds the value of its clock at which it expires. The clock
is compared at the ticks that find the process (or the thread) running, in the program
or in a system call. So the timer is never early, and late by up to a tick of running.
As on Linux, a program that runs only between the ticks can put it off for longer. It may be on the clock of the caller's
own process or of one of its threads; another process's is `EINVAL`. Linux takes that
too, and then has to care for its end. `ITIMER_VIRTUAL` and `ITIMER_PROF` count ticks.

Nobody can sleep on processor time: `clock_nanosleep` answers `EOPNOTSUPP`. On Linux
it works for a process's clock, for threads that watch the others.

## Tests

`cputime_suite` (kernel): what is counted, the split, halts, threads, children, every
clock id, other users, the timers, and soaks over switches, generations of children
and timers.
