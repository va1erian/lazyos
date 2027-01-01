# `sys::memory`

The Rhai module for the Messenger interface `os.lazy.memory.v1`. Wire-level reference: [os.lazy.memory.v1](../../idl/os.lazy.memory.v1.md).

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

## Functions

### `lock(address, length, on_fault)`

`Lock(address: U64, length: U64, on_fault: Bool) -> ()`

Lock `[address, address + length)`. With `on_fault` its pages are marked
only, and come in as they are used. Without, `EAGAIN` means that no
memory is left for it, and `ENOMEM` also that the program may not touch
some of it. The range is locked all the same then, with what could be
brought in, until `Unlock`.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `address` | `U64` | int |
| `length` | `U64` | int |
| `on_fault` | `Bool` | bool |

Returns `()`.

```rhai
let result = sys::memory::lock(address, length, on_fault);
```

### `unlock(address, length)`

`Unlock(address: U64, length: U64) -> ()`

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `address` | `U64` | int |
| `length` | `U64` | int |

Returns `()`.

```rhai
let result = sys::memory::unlock(address, length);
```

### `lock_all(scope, on_fault)`

`LockAll(scope: Scope, on_fault: Bool) -> ()`

Lock everything in `scope`. `Present` also ends an earlier `Coming`.
What there is no memory for is no error: it comes in as it is used.

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `scope` | `Scope` | string (`Scope` variant) |
| `on_fault` | `Bool` | bool |

Returns `()`.

```rhai
let result = sys::memory::lock_all(scope, on_fault);
```

### `unlock_all()`

`UnlockAll() -> ()`

Returns `()`.

```rhai
let result = sys::memory::unlock_all();
```

### `locked()`

`Locked() -> (bytes: U64)`

How many bytes are locked.

Returns `bytes`: `U64` (int).

```rhai
let result = sys::memory::locked();
```

### `resident(address, length)`

`Resident(address: U64, length: U64) -> (pages: U64)`

How many pages of the range are in memory. All pages of a file count,
as what others use is not told, unless the caller opened it for writing,
or owns it and is not confined. At most 1 GiB is looked at
(`EINVAL` beyond).

Arguments:

| Name | IDL type | Script value |
|---|---|---|
| `address` | `U64` | int |
| `length` | `U64` | int |

Returns `pages`: `U64` (int).

```rhai
let result = sys::memory::resident(address, length);
```

## Types

### `Scope`

A string; the constants of this module are:

- `SCOPE_PRESENT` = `"Present"`
- `SCOPE_COMING` = `"Coming"`
- `SCOPE_BOTH` = `"Both"`

`SCOPE` is the array of all of them.

## See also

- [Messenger APIs for Rhai](index.md)
- [msg: Messenger from Rhai](../msg.md)
- [os.lazy.memory.v1 on the wire](../../idl/os.lazy.memory.v1.md)
