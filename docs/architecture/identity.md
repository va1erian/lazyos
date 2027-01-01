# Real, effective and saved ids

**What it is.** How a program that may change its user lowers itself for a
while and comes back, as `seteuid` does on Unix, without anybody gaining a right
they did not have.

**Key files**

| Path | Role |
|---|---|
| `kernel/src/ipc/credentials.rs` | The stamped identity (`Cred`) and its rules |
| `kernel/src/ipc/credentials/stamp.rs` | The gate for stamping other tasks, the audit record |
| `kernel/src/ipc/credentials/ids.rs` | What a task may come back to, and the one function that changes a task's own ids |
| `kernel/src/process/linux/creds.rs` | The Linux calls |
| `idl/identity.midl`, `kernel/src/ipc/kernel_services/identity.rs` | The same through Messenger |
| `kernel/src/tests/linux_suite/ids.rs`, `id_books.rs` | The tests and the soak; who pays, and what is audited |

## What counts

Every task has one stamped identity: user, group, capability bits, label and
session. Files, services and the audit log judge the task by it and by
nothing else. Its user and group are what Unix calls the *effective* ids.

Beside it the kernel keeps, per task, the real and the saved ids and the
capability bits the task put away. They are only ids it may come back to. Only
four things look at them: `access` asks about the real user, as on Linux, a
signal is judged by the sender's real or effective and the target's real or saved
user (so a service lowered from root can still signal root's tasks), and quotas
by the user the task started as ("Home", below). The fourth is what others see
of a process ([procfs.md](procfs.md)): the ids are shown to the user
whose signals it would take. `CAP_KILL` does not count there.

## Rules

1. **Among its own ids a task moves freely.** Real, effective and saved can be
   swapped and copied without a capability.
2. **Any other id takes `CAP_SETUID`,** and user 0 is never among the others:
   only a task that has it in one of the three can keep it. This is the rule the
   gate has for stamping other tasks.
3. **Lowered means lowered.** While the effective user is not 0, the capability
   bits that came with user 0 are put away. They return with it, and never more
   than was put away.
4. **Giving up is for good.** Once none of the three is 0, the bits are gone.
   `setuid` with the capability, and `setresuid` or `SetUser` with all three ids,
   do this.
5. **A new program starts with the effective identity alone.** After `execve`
   and for a program started by a lowered task, all three ids are the effective
   one. Linux leaves the real id, and with it a way up that the program started
   it was not told of. A `fork` or a thread runs on in the same program and keeps
   everything.
6. **A stamp from outside settles everything.** When `logind`, `init` or `elevd`
   stamps a task, it has nothing to come back to.
7. **A lowered task is not its new user's.** A signal needs the sender's real or
   effective user to be the target's real or saved one. Otherwise a service that
   lowered itself to `nobody` for one file could be killed by any `nobody`
   program.

**Home.** The user and the group a task started with are its home for as long as it
can come back to them. Leaving home is a *lasting* change; anything else is an
everyday move.

Refusals and lasting changes go into the audit ring (`os.cred.`), with a reason
that tells giving up user 0 from other changes. Everyday moves do only while the
kernel traces allowed calls, which nothing on a running system turns on yet: a
server that lowers itself around every request would push the refusals out of the
ring. So the ring does not say as whom a service acted in between.

A changed effective id clears the parent-death signal, as on Linux.

The home user pays for the task: memory, descriptors, handles,
channels, queued messages, timers, device claims and CPU time count against that
user's quotas (`credentials::payer_of`), also while the task is lowered. A service
that lowers itself to a user for one file does not use up those quotas of that
user, cannot be starved by them, and leaves nobody with another's bill. Files are
different: what `/tmp` and `/transient` hold counts against the file's owner,
which is the effective user.

An app label changes nothing here: a labelled app holds no capability and has one
user, so it has nowhere to go.

## Through Messenger

`os.lazy.identity.v1` is an interface the kernel serves
([kernel-services.md](kernel-services.md)): `Get`, `SetUser` and `SetGroup`, for
the calling task and no other. Native programs use `user::messenger::identity`.
Developer tools are denied it (`libs/devtool`).

## What stays refused

* `seteuid(0)` and its relatives for a task that does not have user 0. Nobody is
  root on LazyOS, and elevation goes through `elevd`.
* `setfsuid` and `setfsgid` (`ENOSYS`): the filesystem id is the effective one.
* Supplementary groups: a task has one group, so `setgroups` takes only a list
  that says so.
* `CAP_SETUID` covers groups too; there is no separate one.
