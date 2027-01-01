# `os.lazy.identity.v1`

Interface id: `0xd78590d178246cc6`

Who the calling task is, and how it lowers itself
(`docs/architecture/identity.md`). The kernel itself serves this interface
(`docs/architecture/kernel-services.md`): a call reads or changes the ids of
the task that made it and of no other, by the same rules as the Linux calls
(`getresuid`, `setresuid` and their relatives).

A task has a real, an effective and a saved user id, and the same for its
group. Only the effective ones count: files, services and the audit log
judge the task by them. The other two are ids it may come back to.

Nobody gains anything here. A task may pick among the ids it has; another
one takes the capability to change ids, and user 0 is never given to a task
that does not have it among its three. A refusal is the standard error
field with `EPERM`. Refusals are audited, and so is leaving the id the task
started with for good; going down for a while and back is not.

## Methods

| Method | Id | Kind | Signature |
|---|---|---|---|
| Get | 915881719 | sync | `() -> (user: Ids, group: Ids)` |
| SetUser | 792134336 | sync | `(real: Option<U32>, effective: Option<U32>, saved: Option<U32>) -> ()` |
| SetGroup | 1203687834 | sync | `(real: Option<U32>, effective: Option<U32>, saved: Option<U32>) -> ()` |

## Service

- Served under the registry name `os.lazy.identity`; registered once.

## Scopes, deadlines and retries

| Method | Scope interface | Scope id | Deadline | Retry |
|---|---|---|---|---|
| Get | this interface | - | 5000 ms | safe |
| SetUser | this interface | - | 5000 ms | never |
| SetGroup | this interface | - | 5000 ms | never |

## struct `Ids`

- `real: U32`
- `effective: U32`
- `saved: U32`
