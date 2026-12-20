# LazyRAD as a package

Status: **done** (phase A: the package and the Installer handoff, issue #528;
phase B: development labels for Play, issue #529). The LazyRAD IDE and its player
are the core package `os.lazy.lazyrad` ([`packages.md`](packages.md), "Core
packages"), like every other desktop app except LazyShell, the Installer, the
Terminal and Devices.

## 1. Why a package label needed more than a manifest

Two things a package label breaks, which the sections below solve:

1. **Make LazyOS App.** `pkgstore::access::may_inspect` and `may_manage`
   (`libs/pkgstore/src/access.rs`) refuse every labelled caller, whatever its
   manifest declares. The IDE therefore never calls `pkgd`; it hands the package
   to the Installer (section 2.2).
2. **Play.** `lazyrad-os/src/launcher.rs` forks `lrplay` on the project being
   edited and reads its pipes (the IDE's run console). A child inherits its
   parent's label, so under `app:os.lazy.lazyrad` the project's `sys::*` calls
   would be judged against the IDE's permissions, and `msg::serve` names would
   land in the IDE's namespace instead of the app's. A run would not behave like
   the installed app. Section 3 gives Play a `dev:` label.

`files` permissions are consent-only (no kernel file sandbox), so file access is
not a blocker. `pkgd` keeps refusing labelled callers.

## 2. The package and the Installer handoff

### 2.1 The package

* `xui-app/packages/lazyrad/`: `os.lazy.lazyrad`, `abi = "linux"`,
  `args = ["--client"]`, category `development`, `bin/lazyrad.elf` and
  `bin/lrplay.elf`, no `[[mime]]` (no project type is registered), icons, docs.
* `tools/xui/core_packages.py` has a `CoreApp` per package saying which built
  programs go where (from `target/xui` or `target/lazyrad`). The LazyRAD entry
  is optional: built when `tools/lazyrad/build.py` ran, embedded only for
  `LAZYOS_LAZYRAD=1` (`build_support/lazyrad_embed.rs`, `xui_embed.rs`; a missing
  package then fails the build). The archive is about 5.5 MiB, under `pkgd`'s
  8 MiB limit. `run_demo.py --lazyrad` implies `--desktop`.
* The player is the `lrplay` beside the running IDE (`platform::player_beside`,
  located from `argv[0]`, since `current_exe()` answers `/busybox` on LazyOS);
  the packager copies it into every `.lzp`.
* App data is `$HOME/.apps/os.lazy.lazyrad` (`fhs::state::LAZYRAD_APP`).
* Permissions come from a run under `LAZYOS_LABEL_TRACE=1` (AGENTS.md, "Packages
  and the label-policy trace"): `os.lazy.display.v1`, `os.lazy.input.v1`,
  `os.lazy.clipboard.v1`, plus the handoff's `os.lazy.mimed.v1`,
  `os.lazy.init.v1` and `subscribe:system/events/pkg/+`, and `develop = true`
  (section 3).

### 2.2 Installing the apps it builds

The handoff (`lazyrad-os/src/handoff`, over `transport`) never calls `pkgd`:

1. Validate the built package in-process (`pkgstore::inspect::assess`, the same
   function `pkgd`'s `Inspect` runs).
2. Write it to `/transient`.
3. `mimed.Open(path, "install")`. `mimed` asks `init` to launch the Installer
   into the caller's session (as that user, never as root), so it runs
   unlabelled and shows its trusted consent screen, then calls `pkgd.Install`.
4. Learn the outcome from `system/events/pkg/install` and
   `system/events/pkg/denied`, matched by `system_name` and digest (`PkgEvent`
   carries both). The broker delivers the payload inside `central`'s wrapper
   parcel; the client reads it with `rhai_lazy::msg::topics::unwrap`.
5. Start the installed app with `init.Launch(system_name)`; `init` stamps an
   installed app with its own label, not the caller's.

The Installer's wizard is a second consent step (Review, Next, Permissions,
Install, Finish). Cancelling in it publishes no event, so the IDE reports a
cancel after five minutes (`OUTCOME_TICKS`), and its window is blocked while it
waits.

Known gap, optional: an `interfaces` entry grants every method, so
`os.lazy.init.v1` also grants `Stop` and `ListApps` (`Shutdown` refuses
labelled callers already). Method-level entries (`os.lazy.init.v1#Launch`)
would be tighter.

## 3. Development labels for Play (issue #529)

**Status: implemented.** Parts: the
`dev:` label kind and its namespace; the spawn rule
(`kernel/src/ipc/devspawn.rs`, `LabelStamp::Develop`) with correctness and soak
tests in `kernel/src/tests/spawn_suite/dev*.rs`; `spawnv`'s
`personality::STDIO` (the child's 0/1/2 from three of the caller's
descriptors: a `spawnv` child starts on the terminal, so keeping the pipes
needs it); `os.lazy.process.label.spawn.v1`
in `idl/policy.midl`; `develop = true`; `pkgd`'s `Develop` (with a `confirm`
argument: `false` loads only an already approved set, `true` after the
Installer's consent) and its in-memory approvals revoked at logout; the
Installer's `develop` verb (`installer-develop` row, `--develop`);
`pkgctl develop`; `lazyrad_os::devplay` (Play under the label when the IDE runs
labelled, the plain fork otherwise) and `lazyrad --play-dev`. The IDE's own
manifest (`xui-app/packages/lazyrad/manifest.toml`) declares `develop = true` next to `os.lazy.mimed.v1` and
`subscribe:system/events/pkg/+`, so Play from the packaged IDE takes this path.
`tools/lazyrad/devtest.py` packages the IDE as a second test app,
`org.lazy.test.lrdev`, which `tools/screenshot/examples/lazyrad_devplay.json`
uses to exercise the whole path, a declined consent included.

Play must run the project under the permissions the installed app would get,
while the IDE keeps the child's pipes (fork + exec, not `init.Launch`).

| Layer | Change |
|---|---|
| Kernel labels (`kernel/src/ipc/labels.rs`) | A third kind, `dev:<system_name>`. `app_id_of` in `kernel/src/ipc/policy.rs` treats it as owning `app.<sn>.*` names and `app/<sn>/` topics, so served names and topics match the installed app. |
| Kernel spawn (`approve_labelled`, `kernel/src/process/creds.rs`; `spawnv` `AS_LABELLED`) | An unlabelled privileged task may assign any label; in addition a labelled caller may spawn a child into a `dev:` label when its own rules allow it on a new contractual interface `os.lazy.process.label.spawn.v1` with method id `fnv1a32(target label)` (the pattern of `os.lazy.messenger.names.resolve.v1`). uid, gid and session are the caller's; caps never widen; `app:` and `system:` targets stay refused. |
| `idl/policy.midl` | Declare `os.lazy.process.label.spawn.v1` next to `names.resolve.v1` (interface id only; nothing serves it). `LoadLabel` already accepts any well-formed label. |
| Manifest grammar (`libs/lazypkg`, `tools/pkg/pkgmanifest.py`, `libs/lazypkg/tests/cases/manifest.toml`) | `develop = true` under `[permissions]`; `pkgstore::rules::compile` turns it into the spawn rule for `dev:*`; `pkgd`'s explanation table: "Can run apps you are developing, with permissions you approve" (high risk). |
| `idl/pkgd.midl` | `Develop(path) -> (label: String, approved: Bool)`: validate the `.lzp`, compile its rules with `pkgstore::rules::compile`, load them for `dev:<system_name>`. Only the unlabelled Installer calls it (`may_manage` unchanged). `pkgd` keeps the approved rule set per `dev:` label in memory; an unchanged or narrower set is approved without asking again. Rules are dropped at logout and never persisted. Audited in `pkg.log`. |
| Installer | A `develop` verb (`mimed` registration for `application/x-lazyos-package`): "Run <app> from LazyRAD with these permissions", then `Develop`. |
| `lazyrad-os` | Play derives the manifest as Make LazyOS App does, ensures the dev label is approved (Installer via `mimed.Open(path, "develop")` when not), then spawns `lrplay` with `AS_LABELLED "dev:<sn>"` keeping the pipes. Needs the IDE's manifest to declare `develop = true`. |

### 3.1 Tests

Per AGENTS.md "Testing requirement for kernel components", these exist or are run:

* kernel (`kernel/src/tests/`): spawn into `dev:` refused without the rule,
  allowed with it, refused into `app:`/`system:` labels, caps never widen,
  the child's names and topics resolve to the `dev:` app's namespace; a
  spawn/exit soak under a `dev:` label; `python tools/test/run.py --accel none`
  passes;
* host: `cargo test -p lazypkg -p pkgstore` (grammar, compile, `Develop`
  approval cache), `python tools/pkg/test_build.py`;
* integration: a session script (`tools/screenshot/examples/`) that plays a
  `sys::*` sample from the packaged IDE and shows no `LABEL:DENY` for the
  sample's derived permissions.

### 3.2 Alternatives rejected

* A broad IDE manifest so Play runs under the IDE's label: misleading consent,
  topics and served names still differ from the installed app, and it grows
  toward the 256-rule limit.
* Play as a real install plus `init.Launch`: no kernel change, but it loses
  the run console's pipes, prompts on every permission change and fills
  `/apps` and the menu with development builds.
