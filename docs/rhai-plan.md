# Plan: Rhai as LazyOS's scripting, application and shell language

**Goal:** make [Rhai](https://rhai.rs) the language LazyOS users and developers
use when they don't write Rust:

1. **Scripting.** `.rhai` files run like programs (`#!/bin/rhai`), glue services
   together over Messenger, and can serve interfaces.
2. **Applications.** Small GUI apps (dialogs, settings panes, monitors) are
   LazyRAD forms with Rhai handlers ([`lazyrad-plan.md`](lazyrad-plan.md)).
3. **Shell.** An interactive Rhai shell next to BusyBox `sh` (open, section 4).

Rust stays the language for the kernel, hot-path services (`xuid`,
`messengerd`, `keyd`) and anything performance- or security-critical. BusyBox
`sh` (static musl, Linux ABI) is the system shell and the POSIX shell.

The script-facing docs are [`rhai/`](rhai/index.md); this page holds the design
and what is left.

## 1. Status

| Step | What | State |
|---|---|---|
| R0 | `rhai` command (static musl), `os` module, REPL, `/system/bin/rhai` in the image | done |
| R1 | `libs/rhai-lazy` engine factory with default limits (`limits.rs`), `print`/`debug`, `#!` support (kernel `execve`, `kernel/src/process/linux/shebang.rs`) | done; no VFS module resolver, `import` resolves nothing under `--sandbox` |
| R3a | `midlc --schema`: every IDL interface as a data table (`libs/rhai-lazy/src/msg/idl.rs`); `msg::connect`, method sugar, `invoke`, structured service errors, the real `int 0x80` transport (`msg::gate`) | done |
| R3b | Topics (`msg::subscribe`, `publish`, `on`, `run`, `stop`) and services written in Rhai (`msg::serve`) | done |
| R3c | `midlc --rhai-api`: one documented module per interface (`sys::confd::get`, struct constructors, enum constants, typed topic helpers) | done ([`rhai/msg.md`](rhai/msg.md)) |
| LazyRAD | `msg` and `sys::*` in form scripts, events delivered by the form's window, permissions derived for packaged apps | done ([`lazyrad-messenger-plan.md`](lazyrad-messenger-plan.md)) |
| Build | `python tools/rhai/run.py` builds `rhai`, BusyBox and the image, boots it and judges the serial markers; `tools/run_demo.py` rebuilds `rhai` before every image | done |
| R2 | Rhai shell (`Cmd`, pre-parser, jobs) | open, section 4 |
| R4 | Security integration beyond the limits | partly done, section 5 |
| R5 | Apps on xui | done through LazyRAD; no separate `xui-rhai` app host |
| R6 | Developer experience | docs, cookbook and API reference done; `help(fn)`, `--check` and an `eval_rhai` debug tool open |

Decisions taken while implementing:

- **Generated bindings are data, not code.** `midlc --schema` emits one table of
  interfaces, methods, fields, structs, enums and topics, and one schema-driven
  codec in `rhai-lazy` turns Rhai values into TLV bodies and back. Every service
  is scriptable with nothing written by hand and CI checks the table is current;
  no per-interface code reaches the binary, Rhai stays out of `libs/generated`
  (built by the `no_std` OS workspace), and the same table can serve
  `messengerctl call` or the MCP bridge later.
- **The host is a static-musl program** on the Linux ABI (`rhai-host/`: argv,
  stdio, files, clock) around `libs/rhai-lazy` (`no_std` + `alloc`, host-tested
  against a mock `sys`/fabric). Musl's `malloc` frees, so the user bump
  allocator never mattered for Rhai.
- **`invoke`, not `call`.** Rhai reserves `x.call(...)` for function pointers, so
  the generic entry point is `svc.invoke("Method", args)`; the method sugar
  (`svc.list_topics()`) covers the everyday case.
- **Service names.** IDL files name interfaces, not services. `msg::connect`
  tries the name without `.vN` (`os.lazy.confd`), then the full name; an explicit
  service is `msg::connect(interface, service)`.
- **No ambient authority.** A script calls with its own process credentials;
  refusals come back from the service with their errno name and text
  (`os.lazy.confd.v1.Get: path is not readable (EACCES, code 13)`).
- **The gate is installed only on LazyOS**, detected with the Linux `uname`
  syscall, so a host build of `rhai` never issues `int 0x80`.
- **Compose with Unix.** `rhai` is an ordinary command (`rhai -e 'expr'`,
  `rhai script.rhai`, bare `rhai` for the REPL) that reads stdin, writes stdout
  and sets an exit code, so it works in `sh` pipelines and as `#!/bin/rhai`.
  Process plumbing (pipes, job control, redirection) stays with `sh`.
- **Scripting is a thin, capability-checked veneer over Messenger.** Engine
  limits are a second layer, `eval` is disabled by `--sandbox`, and config files
  stay declarative (TOML / confd): Rhai is for hooks and glue, not manifests.

## 2. Why Rhai (and not Lua or a homegrown interpreter)

| Criterion | Rhai | Lua (`mlua`) |
|---|---|---|
| Pure Rust, no C toolchain | yes | no (C source) |
| `no_std` + `alloc` supported upstream | yes | no |
| Embedding API (register Rust fns/types) | mature | mature |
| Built-in sandbox limits (ops, depth, sizes) | yes | manual |
| Custom syntax hooks | yes | no |
| Maintenance cost to us | low (upstream) | C + FFI |

A homegrown interpreter would repeat functions, closures, maps, modules, error
handling and an embedding API that Rhai ships and tests
([`dyon-feasibility.md`](dyon-feasibility.md) records why Dyon was rejected).

## 3. Architecture

```text
 .rhai scripts / REPL lines / LazyRAD form handlers
                 │
       ┌─────────▼──────────┐
       │ /system/bin/rhai   │  rhai-host: REPL, script runner
       ├────────────────────┤
       │ libs/rhai-lazy     │  engine factory, limits, bindings:
       │   os::   args, env, exit, clock, sleep, read, write, ls, stdin_text
       │   msg::  Messenger calls, topics, services
       │   sys::  generated, one module per interface
       └────────────────────┘
```

- **One host binary.** There is no dynamic linking, so every binary embedding
  Rhai pays for the whole engine. `/system/bin/rhai` runs the REPL and scripts;
  the LazyRAD player embeds the same crate.
- **`libs/rhai-lazy`** holds the engine factory (limits, `on_print`/`on_debug`)
  and every binding module; it is host-testable with `cargo test`.
- **Generated bindings** come from the IDL, so the API reference
  ([`rhai/api/`](rhai/api/index.md)) never drifts from the services.

## 4. Open: the Rhai shell (R2)

The shell would be Rhai with a command layer on top. A spike against Rhai 1.26.1
settled how: Rhai's grammar expresses every shell *semantic* but not bare POSIX
*text*, because its tokenizer drops whitespace and treats `-`, `/`, `*`, `.`, `>`
and `&` as operators (`ls -l /home/x.rs` would become `ls - l / home / x . rs`).
Shell syntax therefore lives in three layers. Making it the login shell is gated
on parity with BusyBox `sh` and pty job control; it would ship as an extra
command first.

1. **Prompt pre-parser.** A line whose first bare word is not a Rhai keyword,
   variable or function in scope is a command. A pure function
   (`&str -> Rewritten`, table-driven tests) rewrites command lines (POSIX word
   splitting, quoting, globbing, `|`, `>`, `>>`, `<`, `2>&1`, `&&`, `||`, `&`,
   `$(...)`) into calls on layer 2; everything else goes to Rhai unchanged.
   `!ls` always means a command, `(ls)` always an expression.
2. **`Cmd` values.** Pipelines built in code with operator overloading
   (`(cmd(["cat","f"]) | cmd(["grep","x"])) > "out"`, `.run()`, `.spawn()`,
   `.lines()`, `.capture()`). `>` binds tighter than `|` in Rhai, so
   `a | b > f` groups as `a | (b > f)`, which matches shell meaning (the
   redirect belongs to the last stage); a test pins it. Process-to-process pipes
   are wired by the OS; Rhai is never in the data path.
3. **`sh "..."`** runs a shell-syntax string through the pre-parser. A bare form
   (`sh ls -l;`) is possible with Rhai's `$raw$` custom syntax but the raw
   reader consumes the terminator, so it is deferred until fixed upstream.

Process control is host functions and handles (`spawn` returns a `Job` with
`wait`, `kill`, `status`; `&`, `jobs`, `fg`, `bg` are shell built-ins; Ctrl-C sets
a flag checked by Rhai's `on_progress`, which aborts with a catchable
`Interrupted`). It needs a spawn-capable `os` module (today's has none) and, for
Ctrl-Z and job control, the pty work ([#162](https://github.com/va1erian/lazyos/issues/162)).

Other open items: services in Rhai under `init` supervision (`exec =
"/system/bin/rhai /srv/foo.rhai"` with `on_call`/`on_start`), a `script`
subcommand for `messengerctl`, `help(fn)` in the REPL, `rhai --check`, an
`eval_rhai` tool in the MCP debug bridge ([`mcp-debug-bridge.md`](mcp-debug-bridge.md),
debug builds only), a VFS module resolver, and audit of script start/exit in
`logd`.

## 5. Security

- A script runs with its process's credentials; there is no ambient authority.
  Engine limits (`libs/rhai-lazy/src/limits.rs`: operations, call levels,
  expression depth, string/array/map size, I/O bytes, sleep) are a second, finer
  layer, not the security boundary.
- An installed app's scripts reach only what its manifest declares; the kernel
  enforces the manifest's rules on the app's process, so the bindings do not
  reimplement policy ([`security-model.md`](security-model.md) section 6).
- Denied calls surface as Rhai errors carrying the friendly-denial text,
  catchable with `try`/`catch`.
- `eval` is disabled with `--sandbox`; it should also be off in service and app
  contexts.

## 6. Language-level decisions

| Topic | Decision | Reason |
|---|---|---|
| Numbers | `i64` + `f64` (Rhai defaults) | Shell math and sizes need integers. |
| Strings | Rhai `ImmutableString` | Cheap clones. |
| `sync` feature | Off | User processes are single-threaded; `Rc` is smaller and faster. |
| Shell operators | Overload `\|`, `>`, `>>`, `<` on `Cmd`; one custom operator `\|>` | Verified in the spike; no change to Rhai's grammar. |
| Rhai version | Pinned `=1.26.1` | Upstream `no_std` breakage must not block a build. |

## 7. Testing

- **Host:** `cargo test --manifest-path libs/rhai-lazy/Cargo.toml` (bindings
  against an in-memory fabric), `midlc` golden tests (`tools/midlc/test_midlc.py`,
  `test_midlc_rhai.py`).
- **Guest:** `python tools/rhai/run.py` boots an image and judges the
  `RHAI:<name>:PASS|FAIL` markers (`rhai_demo.json`; `--desktop` adds the
  Terminal and the `msg` sessions, `--lazyrad` the LazyRAD Messenger sample).

## 8. Risks

| Risk | Impact | Mitigation |
|---|---|---|
| Binary size / boot read time | Slower boot, larger image | One shared host crate; feature trimming. |
| Tree-walking speed on soft-float code | Slow numeric scripts | Keep hot paths in Rust; expose fast built-ins. |
| Shell sugar ambiguity (`ls` the command vs. a variable) | Surprising behaviour | Scope-aware rule plus the `!`/`()` escapes. |
| Operator precedence is fixed for built-ins | `a \| b > f` grouping | Matches shell meaning; a test pins it. |

## 9. Open questions

1. Are core services ever allowed to be Rhai, or only glue and demo services?
2. Should the Rhai shell be offered by default in the Terminal, or stay opt-in?
