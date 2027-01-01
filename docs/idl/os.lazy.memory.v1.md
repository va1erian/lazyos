# `os.lazy.memory.v1`

Interface id: `0x9888b6c15c411311`

Keeping the caller's own memory in (`docs/architecture/virtual-memory.md`).
The kernel itself serves this interface
(`docs/architecture/kernel-services.md`): a call is about the memory of the
task that made it and of no other, as `mlock` and its relatives are.

Memory a program has used stays in. What it has only asked for comes in when
it is first touched, and a program with a deadline (sound, video) may not
want to wait then. Locking brings it in now. It costs what touching it
costs: the user's memory quota.

A range is rounded out to whole pages. One that is not mapped whole is
`ENOMEM`, and nothing changes. A `Buffer` is
always in memory and is not covered: asking about one is `ENOMEM`.

## Methods

| Method | Id | Kind | Signature |
|---|---|---|---|
| Lock | 1907633506 | sync | `(address: U64, length: U64, on_fault: Bool) -> ()` |
| Unlock | 477731189 | sync | `(address: U64, length: U64) -> ()` |
| LockAll | 263114617 | sync | `(scope: Scope, on_fault: Bool) -> ()` |
| UnlockAll | 2114641460 | sync | `() -> ()` |
| Locked | 1080712883 | sync | `() -> (bytes: U64)` |
| Resident | 642995585 | sync | `(address: U64, length: U64) -> (pages: U64)` |

## Service

- Served under the registry name `os.lazy.memory`; registered once.

## Scopes, deadlines and retries

| Method | Scope interface | Scope id | Deadline | Retry |
|---|---|---|---|---|
| Lock | this interface | - | 30000 ms | safe |
| Unlock | this interface | - | 30000 ms | safe |
| LockAll | this interface | - | 30000 ms | safe |
| UnlockAll | this interface | - | 30000 ms | safe |
| Locked | this interface | - | 30000 ms | safe |
| Resident | this interface | - | 30000 ms | safe |

## enum `Scope`

- Present, Coming, Both
