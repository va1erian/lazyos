# `sys::process`

The Rhai module for the Messenger interface `os.lazy.process.v1`. Wire-level reference: [os.lazy.process.v1](../../idl/os.lazy.process.v1.md).

The processes of the system, and what the system says about itself
(`docs/architecture/procfs.md`). The kernel itself serves this interface
(`docs/architecture/kernel-services.md`), and the files under `/proc` are
written from the same answers.

Anybody may ask which processes there are, whose children they are, what
state they are in and how much they have run: `top` shows as much. Who a
process belongs to and the name it gave itself are told to its own user only;
of another user's the ids are absent and the name is the one the kernel has
for the task, which every task may read anyway.
Nothing here says where a process keeps its memory, which files it has open
or what its arguments are.

A process is named by its pid. A pid is used again after its process is
gone, so an answer is about the process that has the number at that moment.

## Functions

### `list(after)`

`List(after: U32) -> (pids: Array<U32>)`

The pids above `after`, lowest first, 256 at most. Start with 0 and go on
with the last one received until none comes.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `after` | `U32` | int |

Returns `pids`: `Array<U32>` (array of int).

```rhai
let result = sys::process::list(after);
```

### `describe(pid)`

`Describe(pid: U32) -> (info: ProcessInfo)`

The process `pid`; 0 is the caller's own. `ESRCH` when there is none.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `pid` | `U32` | int |

Returns `info`: `ProcessInfo` (map (`ProcessInfo`)).

```rhai
let result = sys::process::describe(pid);
```

### `list_threads(pid, after)`

`ListThreads(pid: U32, after: U32) -> (tids: Array<U32>)`

The threads of process `pid` (0: the caller's own) above `after`, as in
`List`. `ESRCH` when there is no such process.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `pid` | `U32` | int |
| `after` | `U32` | int |

Returns `tids`: `Array<U32>` (array of int).

```rhai
let result = sys::process::list_threads(pid, after);
```

### `describe_thread(pid, tid)`

`DescribeThread(pid: U32, tid: U32) -> (info: ProcessInfo)`

Thread `tid` of process `pid` (0: the caller's own). `ESRCH` when there is
none.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `pid` | `U32` | int |
| `tid` | `U32` | int |

Returns `info`: `ProcessInfo` (map (`ProcessInfo`)).

```rhai
let result = sys::process::describe_thread(pid, tid);
```

### `get_scheduling(tid)`

`GetScheduling(tid: U32) -> (scheduling: Scheduling)`

How thread `tid` (0: the caller) is scheduled. `ESRCH` when there is none.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `tid` | `U32` | int |

Returns `scheduling`: `Scheduling` (map (`Scheduling`)).

```rhai
let result = sys::process::get_scheduling(tid);
```

### `set_scheduling(tid, scheduling)`

`SetScheduling(tid: U32, scheduling: Scheduling) -> ()`

Change it. Of another process, to make the thread more important than it
is, or to clear `reset_on_fork`, a caller needs privilege: `EPERM`. With policy `Idle` the nice
value given is not looked at and the thread's stays.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `tid` | `U32` | int |
| `scheduling` | `Scheduling` | map (`Scheduling`) |

Returns `()`.

```rhai
let result = sys::process::set_scheduling(tid, scheduling);
```

### `wait_child(pid, changes, keep, wait_ms)`

`WaitChild(pid: U32, changes: Bool, keep: Bool, wait_ms: U32) -> (news: ChildNews)`

What became of child `pid` of the calling program (0: any of its children).
Without `changes` only an end counts; with it also that the child stopped
or went on, the last of the two. Each is told once, and a child whose end
was told is gone, its pid with it; `keep` leaves both for the next call.
While there is nothing to tell the call waits `wait_ms` (at most 10000), then
answers `ETIMEDOUT`; with 0 it answers `EAGAIN` at once. `ECHILD` when
there is no such child, `EINTR` when a signal ends the wait.
`Send` of `os.lazy.signal.v1` stops a program and lets it go on.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `pid` | `U32` | int |
| `changes` | `Bool` | bool |
| `keep` | `Bool` | bool |
| `wait_ms` | `U32` | int |

Returns `news`: `ChildNews` (map (`ChildNews`)).

```rhai
let result = sys::process::wait_child(pid, changes, keep, wait_ms);
```

### `system()`

`System() -> (info: SystemInfo)`

What the system says about itself.

Returns `info`: `SystemInfo` (map (`SystemInfo`)).

```rhai
let result = sys::process::system();
```

## Types

### `OwnerIds`

The three ids of a user or a group (`docs/architecture/identity.md`).

| Name | IDL type | Script value |
|---|---|---|
| `real` | `U32` | int |
| `effective` | `U32` | int |
| `saved` | `U32` | int |

```rhai
let value = sys::process::new_owner_ids();
```

### `CpuTime`

Time on the processor, in nanoseconds.

| Name | IDL type | Script value |
|---|---|---|
| `user` | `U64` | int |
| `system` | `U64` | int |

```rhai
let value = sys::process::new_cpu_time();
```

### `ProcessInfo`

One process, or one thread of it.

| Name | IDL type | Script value |
|---|---|---|
| `pid` | `U32` | int |
| `tid` | `U32` | int |
| `parent` | `U32` | int |
| `group` | `U32` | int |
| `session` | `U32` | int |
| `state` | `RunState` | string (`RunState` variant) |
| `threads` | `U32` | int |
| `nice` | `I32` | int |
| `cpu_ticks` | `U64` | int |
| `name` | `String` | string |
| `user` | `Option<OwnerIds>` | map (`OwnerIds`) or () |
| `owner_group` | `Option<OwnerIds>` | map (`OwnerIds`) or () |
| `time` | `CpuTime` | map (`CpuTime`) |
| `children_time` | `CpuTime` | map (`CpuTime`) |

```rhai
let value = sys::process::new_process_info();
```

### `SystemInfo`

What the system says about itself.

| Name | IDL type | Script value |
|---|---|---|
| `pid_max` | `U32` | int |
| `threads_max` | `U32` | int |
| `tainted` | `U64` | int |
| `command_line` | `String` | string |
| `os_type` | `String` | string |
| `release` | `String` | string |
| `host_name` | `String` | string |

```rhai
let value = sys::process::new_system_info();
```

### `Scheduling`

| Name | IDL type | Script value |
|---|---|---|
| `policy` | `SchedPolicy` | string (`SchedPolicy` variant) |
| `nice` | `I32` | int |
| `reset_on_fork` | `Bool` | bool |

```rhai
let value = sys::process::new_scheduling();
```

### `ChildNews`

| Name | IDL type | Script value |
|---|---|---|
| `pid` | `U32` | int |
| `user` | `U32` | int |
| `change` | `ChildChange` | string (`ChildChange` variant) |
| `value` | `U32` | int |
| `time` | `CpuTime` | map (`CpuTime`) |

```rhai
let value = sys::process::new_child_news();
```

### `RunState`

A string; the constants of this module are:

- `RUN_STATE_RUNNING` = `"Running"`
- `RUN_STATE_SLEEPING` = `"Sleeping"`
- `RUN_STATE_DISK_WAIT` = `"DiskWait"`
- `RUN_STATE_STOPPED` = `"Stopped"`
- `RUN_STATE_ZOMBIE` = `"Zombie"`

`RUN_STATE` is the array of all of them.

### `SchedPolicy`

A string; the constants of this module are:

- `SCHED_POLICY_OTHER` = `"Other"`
- `SCHED_POLICY_BATCH` = `"Batch"`
- `SCHED_POLICY_IDLE` = `"Idle"`

`SCHED_POLICY` is the array of all of them.

### `ChildChange`

A string; the constants of this module are:

- `CHILD_CHANGE_EXITED` = `"Exited"`
- `CHILD_CHANGE_KILLED` = `"Killed"`
- `CHILD_CHANGE_STOPPED` = `"Stopped"`
- `CHILD_CHANGE_CONTINUED` = `"Continued"`

`CHILD_CHANGE` is the array of all of them.

## See also

- [Messenger APIs for Rhai](index.md)
- [msg: Messenger from Rhai](../msg.md)
- [os.lazy.process.v1 on the wire](../../idl/os.lazy.process.v1.md)
