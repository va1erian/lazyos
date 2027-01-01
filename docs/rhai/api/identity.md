# `sys::identity`

The Rhai module for the Messenger interface `os.lazy.identity.v1`. Wire-level reference: [os.lazy.identity.v1](../../idl/os.lazy.identity.v1.md).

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

## Functions

### `get()`

`Get() -> (user: Ids, group: Ids)`

The caller's ids.

Returns a map:

| Name | IDL type | Script value |
|---|---|---|
| `user` | `Ids` | map (`Ids`) |
| `group` | `Ids` | map (`Ids`) |

```rhai
let result = sys::identity::get();
```

### `set_user(real, effective, saved)`

`SetUser(real: Option<U32>, effective: Option<U32>, saved: Option<U32>) -> ()`

Change the caller's user ids; an absent one stays. While the effective
id is not 0, capabilities that came with user 0 are put away. Once none
of the three is 0 they are gone for good: to give user 0 up, set all
three. Starting a program also leaves only the effective id. `EINVAL`
for the id 4294967295, which nobody has.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `real` | `Option<U32>` | int or () |
| `effective` | `Option<U32>` | int or () |
| `saved` | `Option<U32>` | int or () |

Returns `()`.

```rhai
let result = sys::identity::set_user(real, effective, saved);
```

### `set_group(real, effective, saved)`

`SetGroup(real: Option<U32>, effective: Option<U32>, saved: Option<U32>) -> ()`

Change the caller's group ids; an absent one stays. Change the group
before the user: afterwards the capability it takes may be gone.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `real` | `Option<U32>` | int or () |
| `effective` | `Option<U32>` | int or () |
| `saved` | `Option<U32>` | int or () |

Returns `()`.

```rhai
let result = sys::identity::set_group(real, effective, saved);
```

## Types

### `Ids`

The three ids of a user or a group.

| Name | IDL type | Script value |
|---|---|---|
| `real` | `U32` | int |
| `effective` | `U32` | int |
| `saved` | `U32` | int |

```rhai
let value = sys::identity::new_ids();
```

## See also

- [Messenger APIs for Rhai](index.md)
- [msg: Messenger from Rhai](../msg.md)
- [os.lazy.identity.v1 on the wire](../../idl/os.lazy.identity.v1.md)
