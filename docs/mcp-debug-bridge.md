# MCP debug bridge

`tools/mcp/debug_bridge.py` is a host-side MCP server that exposes live
LazyOS state as structured JSON tools, so an agent does not have to
screenshot the console or scrape human-formatted serial text. It
complements the `TEST:` serial harness (batch correctness and soak checks)
and the QMP screenshot/input pipeline (pixels, required by `AGENTS.md` for
graphics); it replaces neither. Usage and wire details: `tools/mcp/README.md`;
CI: `.github/workflows/mcp-bridge.yml`.

## Two transports

**Serial (QEMU only).** `messengerctl` (a `LAZYOS_MESSENGERCTL=1` image)
prints one `MCP:<NAME>:{json}` line per command (`stats-json`,
`tasks-json`); the kernel mirrors the console to serial and the script tails
the serial log through the QMP tooling (`tools/screenshot/qemu_qmp.py`).
Tools:

| Tool | Source |
|---|---|
| `fabric_stats` | the versioned `FabricStats` block from the `messenger` syscall `stats` op |
| `list_tasks` | a read-only scheduler snapshot, native syscall 13 (`kernel/src/task/introspect.rs`) |

**TCP over `dbgd`** (`python tools/mcp/debug_bridge.py --connect HOST`, see
[`dbgd.md`](dbgd.md) and [`dbgd-plan.md`](dbgd-plan.md)). It works against
QEMU with user networking or a real PC, and adds the log, device, driver, USB,
hardware-report, Messenger (`messenger_registry`, `messenger_services`,
`messenger_topics`), `fs_read`, `pci_config`, `mmio_read` and raw `dbgd_call`
tools. On a `LAZYOS_DBGD_CONTROL=1` box it also offers `service_reload`,
`service_restart`, `service_revert`, `service_reloads`, `app_install` and
`app_relaunch` (hot reload with rollback). Prefer it whenever the box has a
network card; the `lazyos-dbg` skill covers how to read the data.

## Rules for new tools

- Read-only snapshots taken under the locks the subsystem already uses (no new
  locking model), serialized to a small struct with a leading version word so
  the host can detect skew.
- Reuse existing in-kernel data sources instead of duplicating them.
- Each kernel-side accessor ships with a correctness test under
  `kernel/src/tests/`.
- Keep the bridge read-only unless a mutation goes through the controlled
  `dbgd` control path.

## Open work

- A live allocator view (`memory_stats`; syscall 14 covers part of it) on the
  serial transport.
- A VFS/ext2 node inspector beyond `fs_read`.
