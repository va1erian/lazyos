# `confd` implementation notes

How the service in [`confd-plan.md`](confd-plan.md) is built today, and the
limits that follow from it. The interface is `idl/confd.midl`
(`os.lazy.confd`, reference in [`idl/os.lazy.confd.v1.md`](idl/os.lazy.confd.v1.md)).

## Layout

| Part | Where |
|---|---|
| Store core, commit logic, paths, codec, announce rules | `libs/confd/src/` (`service.rs`, `store.rs`, `path.rs`, `codec.rs`, `announce.rs`, `dir.rs`, `fs.rs`) |
| Service binary and its VFS `StoreFs` | `user/src/bin/confd.rs`, `user/src/bin/confd/storage.rs` |
| CLI | `user/src/bin/confctl.rs` (`get`, `set`, `delete`, `list`, `watch`, plus the `demo` self-test `confd` spawns at boot) |
| Kernel suite | `kernel/src/tests/confd_suite.rs` |
| Evidence sessions | `tools/screenshot/examples/confd_demo.json`, `confd_user_topics.json` |

## Design

- **Store core.** `Confd<F: StoreFs, S: ChangeSink>` holds the committed
  `Store`, its backing `StoreFs` and a change sink. A mutation is applied to a
  **clone**, persisted, swapped in only on success, then announced. A persist
  failure returns `CONFD_IO` and leaves the live store and the published
  state unchanged. The core is Messenger- and syscall-free, so the host tests,
  the kernel suite and the ring-3 binary drive the same commit logic.
- **Caller identity.** The service takes the caller's uid only from
  `sys::cred_get(Some(message.sender))`.
- **Persistence.** `StoreFs` is bound to the VFS: write `store.tmp`, `fsync`,
  `rename` over `store`. The store lives in `/conf` on the OS volume
  (`fhs::state::CONF_ROOT`, mode 0700) once a probe write succeeds; otherwise
  in `/transient/conf` (ramfs, `fhs::state::CONF_FALLBACK`), with a warning
  and health `degraded` (settings then last until the next boot).
- **Announcements.** Committed `sys/` changes are published on
  `system/confd/changed/<path>`; `user/<uid>/<rest>` changes on
  `user/<uid>/confd/changed/<rest>`, in the kernel's per-uid topic namespace
  (only that uid and root may subscribe). The payload is `(path, deleted)`,
  never the value. Other paths commit silently. Publishing is best-effort:
  a path deeper than the broker's `MAX_SEGMENTS = 8` is not announced.
- **Kernel `fsync`.** Native syscall 22 flushes a regular file alone
  (`flush_node`); a directory flushes its mount. Linux ABI `fsync` (74) is
  `ENOSYS`.

## Limits

- ext2 is not journaled for this path: a power loss *during* the rename leaves
  the old or the new directory entry, not a torn file. The ramfs fallback
  replaces under one lock.
- `libs/confd` bounds logical `path + value` at 1 MiB, but encoded framing can
  exceed the VFS's 1 MiB write cap, so a maximal store fails to persist with
  `CONFD_IO` (the store is unchanged).
- The kernel soak (`confd_soak_sets_and_restarts`) is single-threaded: it
  drives the shared core with several logical callers (`sys`, `user/1000`,
  `user/1001`) and periodic reloads, because kernel tests cannot run the
  ring-3 service.
