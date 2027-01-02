# `sys::signal`

The Rhai module for the Messenger interface `os.lazy.signal.v1`. Wire-level reference: [os.lazy.signal.v1](../../idl/os.lazy.signal.v1.md).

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

## Functions

### `send(pid, signal, value)`

`Send(pid: U32, signal: U32, value: U64) -> ()`

Send `signal` with `value` to process `pid`. Signal 0 only asks whether
it could be sent.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `pid` | `U32` | int |
| `signal` | `U32` | int |
| `value` | `U64` | int |

Returns `()`.

```rhai
let result = sys::signal::send(pid, signal, value);
```

### `send_to_thread(pid, tid, signal, value)`

`SendToThread(pid: U32, tid: U32, signal: U32, value: U64) -> ()`

The same to thread `tid` of process `pid` alone.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `pid` | `U32` | int |
| `tid` | `U32` | int |
| `signal` | `U32` | int |
| `value` | `U64` | int |

Returns `()`.

```rhai
let result = sys::signal::send_to_thread(pid, tid, signal, value);
```

### `hold(signals)`

`Hold(signals: U64) -> (before: U64)`

Hold back `signals` too. The answer is what the calling thread held back
before, for `Release`.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `signals` | `U64` | int |

Returns `before`: `U64` (int).

```rhai
let result = sys::signal::hold(signals);
```

### `release(signals)`

`Release(signals: U64) -> (before: U64)`

Let `signals` through again. What waited has its effect at once.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `signals` | `U64` | int |

Returns `before`: `U64` (int).

```rhai
let result = sys::signal::release(signals);
```

### `waiting()`

`Waiting() -> (signals: U64)`

The signals that are held back and wait for the calling thread or its
process.

Returns `signals`: `U64` (int).

```rhai
let result = sys::signal::waiting();
```

### `take(signals, wait_ms)`

`Take(signals: U64, wait_ms: U32) -> (taken: Taken)`

Take one of `signals`, the lowest first. While there is none the call
waits `wait_ms` (at most 10000), then answers `ETIMEDOUT`; with 0 it
answers `EAGAIN` at once. `EINTR` when another signal ends the wait.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `signals` | `U64` | int |
| `wait_ms` | `U32` | int |

Returns `taken`: `Taken` (map (`Taken`)).

```rhai
let result = sys::signal::take(signals, wait_ms);
```

## Types

### `Taken`

A signal that was taken.

| Name | IDL type | Script value |
|---|---|---|
| `signal` | `U32` | int |
| `code` | `I32` | int |
| `pid` | `U32` | int |
| `uid` | `U32` | int |
| `value` | `U64` | int |

```rhai
let value = sys::signal::new_taken();
```

## See also

- [Messenger APIs for Rhai](index.md)
- [msg: Messenger from Rhai](../msg.md)
- [os.lazy.signal.v1 on the wire](../../idl/os.lazy.signal.v1.md)
