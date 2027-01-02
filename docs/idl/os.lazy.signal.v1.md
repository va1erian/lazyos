# `os.lazy.signal.v1`

Interface id: `0x9658c73f96b59c40`

Signals (`docs/architecture/wait-signals.md`): sending one with a value, and
taking one where the program wants it instead of being interrupted or ended
by it. They are the signals of Linux programs: what is sent here arrives there as
from `sigqueue`, and the other way round.

The kernel itself serves this interface
(`docs/architecture/kernel-services.md`): it answers as the calling task.
Who may signal whom is what it is for `kill`: a program its own user's, and a
confined program only itself.

Signals have Linux's numbers, 1 to 64, and a set of them has the bit
`1 << (number - 1)` for each. `SIGKILL` and `SIGSTOP` can be neither held
back nor taken; in a set they are left out. From 32 on a signal waits as often
as it was sent, below only once.

What a thread holds back is its own, as in Linux. To take signals sent to the
program, hold them back in every thread: a new one starts with what the
one that made it held back.

Refusals are the standard error field with a Linux errno: `ESRCH`, `EPERM`
and `EINVAL` as for `kill`, `EAGAIN` when too many wait already, and for
`Take` what is said there.

## Methods

| Method | Id | Kind | Signature |
|---|---|---|---|
| Send | 1921914063 | sync | `(pid: U32, signal: U32, value: U64) -> ()` |
| SendToThread | 1476741518 | sync | `(pid: U32, tid: U32, signal: U32, value: U64) -> ()` |
| Hold | 770872792 | sync | `(signals: U64) -> (before: U64)` |
| Release | 1830722334 | sync | `(signals: U64) -> (before: U64)` |
| Waiting | 1229262408 | sync | `() -> (signals: U64)` |
| Take | 215734390 | sync | `(signals: U64, wait_ms: U32) -> (taken: Taken)` |

## Service

- Served under the registry name `os.lazy.signal`; registered once.

## Scopes, deadlines and retries

| Method | Scope interface | Scope id | Deadline | Retry |
|---|---|---|---|---|
| Send | this interface | - | 20000 ms | never |
| SendToThread | this interface | - | 20000 ms | never |
| Hold | this interface | - | 20000 ms | safe |
| Release | this interface | - | 20000 ms | safe |
| Waiting | this interface | - | 20000 ms | safe |
| Take | this interface | - | 20000 ms | never |

## struct `Taken`

- `signal: U32`
- `code: I32`
- `pid: U32`
- `uid: U32`
- `value: U64`
