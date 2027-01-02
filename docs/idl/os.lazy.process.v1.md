# `os.lazy.process.v1`

Interface id: `0x39945535821ec9c5`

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

## Methods

| Method | Id | Kind | Signature |
|---|---|---|---|
| List | 220805025 | sync | `(after: U32) -> (pids: Array<U32>)` |
| Describe | 582948360 | sync | `(pid: U32) -> (info: ProcessInfo)` |
| ListThreads | 99356674 | sync | `(pid: U32, after: U32) -> (tids: Array<U32>)` |
| DescribeThread | 1855255304 | sync | `(pid: U32, tid: U32) -> (info: ProcessInfo)` |
| GetScheduling | 145358369 | sync | `(tid: U32) -> (scheduling: Scheduling)` |
| SetScheduling | 573674701 | sync | `(tid: U32, scheduling: Scheduling) -> ()` |
| WaitChild | 1269541526 | sync | `(pid: U32, changes: Bool, keep: Bool, wait_ms: U32) -> (news: ChildNews)` |
| System | 254903484 | sync | `() -> (info: SystemInfo)` |

## Service

- Served under the registry name `os.lazy.process`; registered once.

## Scopes, deadlines and retries

| Method | Scope interface | Scope id | Deadline | Retry |
|---|---|---|---|---|
| List | this interface | - | 5000 ms | safe |
| Describe | this interface | - | 5000 ms | safe |
| ListThreads | this interface | - | 5000 ms | safe |
| DescribeThread | this interface | - | 5000 ms | safe |
| GetScheduling | this interface | - | 5000 ms | safe |
| SetScheduling | this interface | - | 5000 ms | safe |
| WaitChild | this interface | - | 20000 ms | never |
| System | this interface | - | 5000 ms | safe |

## struct `OwnerIds`

- `real: U32`
- `effective: U32`
- `saved: U32`

## struct `CpuTime`

- `user: U64`
- `system: U64`

## struct `ProcessInfo`

- `pid: U32`
- `tid: U32`
- `parent: U32`
- `group: U32`
- `session: U32`
- `state: RunState`
- `threads: U32`
- `nice: I32`
- `cpu_ticks: U64`
- `name: String`
- `user: Option<OwnerIds>`
- `owner_group: Option<OwnerIds>`
- `time: CpuTime`
- `children_time: CpuTime`

## struct `SystemInfo`

- `pid_max: U32`
- `threads_max: U32`
- `tainted: U64`
- `command_line: String`
- `os_type: String`
- `release: String`
- `host_name: String`

## struct `Scheduling`

- `policy: SchedPolicy`
- `nice: I32`
- `reset_on_fork: Bool`

## struct `ChildNews`

- `pid: U32`
- `user: U32`
- `change: ChildChange`
- `value: U32`
- `time: CpuTime`

## enum `RunState`

- Running, Sleeping, DiskWait, Stopped, Zombie

## enum `SchedPolicy`

- Other, Batch, Idle

## enum `ChildChange`

- Exited, Killed, Stopped, Continued
