# LazyVM on LazyOS

Companion to [`AGENTS.md`](../../AGENTS.md); covers: LazyVM, the Java 8
bytecode VM that runs on LazyOS and Windows, and the LazyOS-side work it
needs: the `LAZYOS_LAZYVM` build switch and the test hook (LOS-01, below); the
display grant (LOS-02); the `midlc` Java backend (LOS-03: `midlc.py --java` and
`conformance_java.py`, [`midl.md`](../midl.md) "Generated Java", whose output
LazyVM checks in with its `tools/msg_gen.py`); and app packaging (LOS-04).

LazyVM lives in its own repository (`lazyvm`). Its plan is `docs/plan.md` and
`docs/plan-2.md` there; the LazyOS-side items are `LOS-01` to `LOS-04` at the
end of `plan-2.md`. On LazyOS it is a static `x86_64-unknown-linux-musl` `std`
program run through the Linux ABI, like `xui-app`: windows through xuid's
`os.lazy.display.v1` client mode, Messenger through `lazyos-sys`, and one
wait set over its call-completion doorbell, endpoints and an epoll descriptor for its event loop
([`messenger.md`](../messenger.md) sections 6, 7 and 15,
[`architecture/call-completion.md`](../architecture/call-completion.md),
[`architecture/endpoint-fd.md`](../architecture/endpoint-fd.md)).

## The build switch (`LAZYOS_LAZYVM=1`)

`LAZYOS_LAZYVM=1` (`run_demo.py --lazyvm`) copies LazyVM's staging tree, as
it is, to `fhs::LAZYVM` (`/system/lazyvm`): `bin/lazyvm` (the static VM,
executable like everything under the stage's `bin/`), the class library
(`lib/lazyrt.jar` or the class tree `lib/lazyrt/`) and `tests/` (classes or
jars). The stage is `target/lazyvm/stage`, or the directory
`LAZYOS_LAZYVM_STAGE` names; LazyVM's own tools write it. With the switch on,
a missing stage (or one without `bin/lazyvm`) fails the build with a message;
off, nothing is read. Links in the stage are followed; a broken link, a
name that is not UTF-8, or a directory reached twice (a link cycle, or two
links to one tree) also fails the build, naming the path. A top-level
`commands` file in the stage is replaced by `LAZYOS_LAZYVM_COMMANDS` when that
is set. Code: `build_support/lazyvm_embed.rs`, tests
`cargo test -p build-support-tests lazyvm`.

## Running LazyVM tests

`tools/lazyvm/run.py` runs command lines inside a real LazyOS boot under
QEMU and writes what each printed (LOS-01):

```bash
python tools/lazyvm/run.py --commands cmds.txt --out results [--no-build] [--accel none] [--timeout 120] [--net]
```

`--net` is for programs that use sockets. The fixture as init leaves the boot with no
stack, so there `netd` owns the boot (`LAZYOS_NETD=1`, args `fixture=1`) and starts the
fixture in the place of its `netfix` once it has an address, with a virtio-net card under
QEMU's user networking. `run.py` also runs the host peers of `tools/net/hostpeers.py`: the
echo server the guest reaches at `10.0.2.2:47771`, and a client that keeps connecting into
the guest's port 47773 until it has been served.

`cmds.txt` has one command per line, with LazyOS paths (`/system/lazyvm/bin/lazyvm
-Xbootclasspath:/system/lazyvm/lib/lazyrt -cp /system/lazyvm/tests s1.Hello`),
split like a POSIX shell (`shlex`; blank lines and `#` comments skipped; an
unbalanced quote is an error naming its line). A last word `&` starts the
command in the background, as a shell does: the next line starts at once, the
two run together (LazyVM's two-process Messenger test: a service and its
client), and the boot ends only after every command did. The tool builds the `lazyvm`
ABI fixture (`tools/abi/fixtures/src/lazyvm.rs`) and an image whose boot is
that fixture, with the stage and the command list (`LAZYOS_LAZYVM_COMMANDS`,
at `fhs::LAZYVM_COMMANDS`) on a fresh 256 MiB OS volume, and copies it to
`target/lazyvm/lazyos-lazyvm.img`. The image build always writes
`target/lazyos.img`, so the tool moves a developer's image there to
`target/lazyvm/lazyos.img.saved` for the build and puts it back afterwards
(`--image` may not name either path). If it cannot put it back, the run fails
saying where the image is, and later runs refuse to start until that file is
moved back. Only the stage, `LAZYOS_OS_SIZE` and `LAZYOS_LIMIT_*` of the
caller's `LAZYOS_*` variables reach that build.

The fixture is the boot program, so nothing else starts `messengerd`; it starts it
first (streams to `/dev/null`, so its log lines cannot corrupt a marker), which
gives `lazy.msg` topics a broker.

The fixture runs the commands in order through the Linux ABI, stdin closed,
each in a process group of its own, and streams each one's stdout and stderr
hex-encoded over the serial log while it reads them, so the bytes arrive
exactly (no CR/LF translation; nothing is normalized). For command `N` (from
1) the tool writes `results/N.stdout` and `results/N.stderr` (separate, each
at most 8 MiB; the tool warns when a stream was cut) and `results/N.exit`, the
status in decimal:

| Status | Meaning |
|--------|---------|
| the program's own | it exited |
| 128 + n | signal n ended it |
| 124 | `--timeout` (per command, default 120 s, at least 1) ran out; the group was killed |
| 125 | no exit status came back (a failed `wait`, or none 5 s after the kill) |
| 127 | it could not start |

The group is also killed when the pipes stay open 5 s after the program
exited (a grandchild holding them). A kill never drops output already read:
the fixture keeps sending until nothing has arrived for 5 s (60 s at most),
and if a pipe was still open then, the tool warns that the command's output
may be incomplete. Result files of an earlier run in
`results/` are removed first. The host waits on progress, not a fixed
allowance: the boot has 300 s to reach the fixture, a command its timeout
plus the fixture's grace, and the run fails after 60 s with no marker line
beyond that. It exits 0 when every command ran, whatever their statuses, and
1 with a message when the build, the boot or the harness failed (serial log in
`results/qemu/serial.log`). The command list is part of the image, so
`--no-build` boots the last image as it is and fails if it was built for
other commands. Self-test: `python tools/lazyvm/test_judge.py`.

Work in this repo for LazyVM follows this repo's `AGENTS.md` (build switch,
core package, both front ends, evidence by pixels and serial markers) **and**
the shared LazyVM rules below. The block is an identical copy of the one in
LazyVM's `AGENTS.md`, which is the master; LazyVM's `tools/check_rules.py
--lazyos <path>` compares them.

## Desktop apps on LazyVM (LOS-02)

LazyVM's `lazy.ui` apps run on the desktop like any xui app:

- **The runtime.** LazyVM stages `bin/lazyvm-ui` beside `bin/lazyvm`: a static
  musl program built from LazyVM's GPL `crates/lazyvm-lazyos` against this
  checkout's `xui-app` (`LazyOSBackend::connect_with_font`, so the binary
  carries no font). It reads the UI faces from `fhs::share::FONTS_XUI`
  (`/system/share/fonts/xui`), which the image fills from `assets/fonts` when
  it embeds LazyVM, and prints `LAZYVM:UI:UP:PASS` on its first frame.
- **Packages.** `entry.abi = "lazyvm"` makes a package's `entry.binary` a jar
  under `resources/`; `init` starts `/system/lazyvm/bin/lazyvm-ui
  -Xbootclasspath:/system/lazyvm/lib/lazyrt.jar -jar <jar> <entry.args>` under
  the app's label, in the Linux personality ([`packages.md`](../packages.md)).
  `init` splits its launch line on spaces and appends `attempt=N`, so an app
  must not need spaces in an argument and must skip that token.
- **LazyWriter (LazyVM)**, `os.lazy.writerj` (`xui-app/packages/writerj`), is
  the first: LazyVM's `samples/writer`, packaged by `tools/xui/core_packages.py`
  from the stage's `apps/writer.jar` and shipped by images built with
  `LAZYOS_LAZYVM=1` on the desktop.

```bash
# in LazyVM: stage lazyvm, lazyvm-ui, lazyrt.jar and apps/writer.jar here
python tools/lazyos_demo.py --lazyos <this checkout>
# here:
python tools/xui/core_packages.py
LAZYOS_DESKTOP=1 LAZYOS_LAZYVM=1 LAZYOS_XUI_AUTOSTART=writerj cargo build
python tools/screenshot/qemu_session.py --image target/lazyos.img --out shots/writerj     --script tools/screenshot/examples/xui_writerj.json --fail-on "WRITER:[A-Z]+:FAIL"
```

LazyVM's `docs/ui-writer.md` compares it with LazyWriter: size and start-up.

## Packaging a LazyVM app (LOS-04)

`tools/lazyvm/package.py` makes an `.lzp` from a jar, Java or Siesta, for
`abi = "lazyvm"`. Its grants come from the jar: `grants.py` reads which
generated Messenger classes the app calls, directly or through LazyVM's
`lazy.os` in `lazy-api.jar` (`classrefs.py` follows the app's references
into that library, never into generated code), and names them with midlc's
own Java naming:

- `connect` on an interface's class grants the interface;
- `publish` on it grants nothing (an app serves under its own
  `app.<system_name>.<name>` names), but the interface must be one of the
  app's own, `<system_name>.<name>.vN`, as the kernel requires
  (`kernel/src/ipc/policy.rs`; anything else is refused when packaging), and
  its topics are then the app's to publish;
- a topic factory is `subscribe:<pattern>`, or `publish:<pattern>` for an
  interface the app serves; its own `app/<system_name>/` needs no rule;
- any `lazy.ui` class adds the display, cursor, input and clipboard
  interfaces a window uses.

```bash
python tools/lazyvm/package.py --jar notes.jar --system-name os.lazy.notesj \
    --name "Notes (LazyVM)" --out target/pkg/notes.lzp     # --idl app.midl for its own services
python tools/lazyvm/package.py --jar notes.jar --system-name os.lazy.notesj --grants
python tools/lazyvm/test_package.py                        # hand-made class files, no JDK
```

`lazy-api.jar` is read from the LazyVM stage (`--api`). LazyVM's
`tools/package_test.py` checks the grants of a real Java and Siesta jar.

### Opening a `.jar` file

`mimed` types `*.jar` as `application/java-archive`, which the core package
`os.lazy.jarrun` (`xui-app/packages/jarrun`, "Run with LazyVM") opens. Its
jar is LazyVM's `samples/jarrun`, whose manifest says `LazyVM-Run: argument`:
`lazyvm-ui` then runs the `.jar` file named by its first argument instead of
itself (LazyVM `crates/launcher/src/jarfile.rs`). `init` needs nothing new:
it starts the runner like any LazyVM app, under the runner's own label, and
appends the opened file. So an opened jar gets the runner's grants (a window,
the pointer and the keyboard) and nothing more; a program that needs a service
is packaged with `package.py`. A runner never runs another runner, and started
from the menu (no jar) the runner shows a window that says how it is used.

The S10 desktop session is `tools/screenshot/examples/lazyvm_s10.json`; its
first step's note gives the build and the `--fail-on` patterns.

<!-- lazyvm-rules:begin -->
## Shared rules for LazyVM work

**1. What you may read and copy (clean room).**
- You may read: the JVMS SE 8, the JLS SE 8 and the Java SE 8 API Javadoc
  (docs.oracle.com/javase/specs and docs.oracle.com/javase/8/docs/api); class
  files you compiled yourself, and `javap` output of them; the observable
  behaviour of a JVM running our tests (stdout, exceptions, timing); this repo;
  LazyOS; xui; and the documentation of crates we depend on.
- You must not open, read, search, decompile or copy: OpenJDK or any other
  JDK's source (`src.zip`, github.com/openjdk, mirrors, code search results),
  decompiled or disassembled JDK classes (`rt.jar`, `jmods`), or the source of
  another class library or JVM (GNU Classpath, Apache Harmony, Android
  libcore, J9, GraalVM). This applies to snippets in web results and to code
  "from memory". Write it from the spec instead. If a spec is unclear, write
  a test, bless it on the oracle JVM and match its output.
- Do not paste spec or Javadoc prose into the repo. Write doc comments in your
  own words, and cite the section (`// JVMS 5.4.3.3`) instead.

**2. Namespace and naming.**
- Add no `public` or `protected` type, field or method to `java.*` or
  `javax.*` beyond what the Java SE 8 API declares, with its exact signature.
  Helpers are package-private or go in `lazy.internal.*`. Our API is `lazy.*`.
- Never call the product "Java" or "Java compatible", and never use Oracle
  marks in names. It is "LazyVM".

**3. What counts as done (evidence over assertion).**
- A work item is done only when its **Check** in `docs/plan.md` (or `plan-2.md`) passes,
  run by you, on every platform it names. Do not claim behaviour from reading
  the source or from a build that merely compiles.
- `java.*` behaviour is judged by differential tests: `tests/java/...` goldens
  blessed on the oracle JVM with `tools/golden.py --bless`. Never hand-edit a
  `java.*` golden to make a test pass. `lazy.*` goldens are hand-written and
  reviewed.
- From S3 onward, "both" means Windows and LazyOS (`tools/lazyos_test.py`). UI
  work is judged by pixels (goldens or screenshots), not by log lines.
- Say plainly what you could not check, for example an IntelliJ step that
  needs the owner.

**4. Small, clean, one way.**
- Files stay under 500 lines; functions are small and single-purpose;
  comments say why. There is one way to do each thing: reuse the existing
  helper, and do not add a second.
- Every `unsafe` block is minimal, lives in `crates/vm/src/heap` or
  `crates/vm/src/interp` unless the plan says otherwise, and has a
  `// SAFETY:` comment.
- Malformed class files, jars and network input are errors, never panics.
- New dependencies must have a permissive license (MIT, Apache-2.0, BSD, Zlib,
  ISC), be recorded in `THIRD_PARTY.md`, and pass `python tools/licenses.py`.
  Never add `ring`, `aws-lc` or a GPL crate outside `crates/lazyvm-lazyos`.
- The release VM binary (stripped, gzipped) plus `lazyrt.jar` stays under
  4,000,000 bytes on every platform (`python tools/size.py`, decisions.md D14).

**5. Review and merge.**
- Before every push, run the CI basics (`AGENTS.md`, "Before you push"). A
  failing gate is fixed at its cause, never skipped, ignored or loosened.
- Before opening a PR, or marking one ready, review the committed branch in
  a fresh context: the `/code-review` skill (`high` effort for the VM core,
  the class-file parser, the verifier, natives and anything parsing untrusted
  input), or a separate reviewer agent given the diff and not your
  conclusions. Fix every real finding, re-run until a pass finds nothing
  real, and note in the PR which review ran and what changed.
- A PR may be merged (auto-merge included) only when the full CI suite is
  green.
<!-- lazyvm-rules:end -->
