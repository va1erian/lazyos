# Application packages (`.lzp`)

A LazyOS application ships as a single zip archive with the `.lzp` extension.
It holds a manifest, one or more binaries, the shell icons, and optional
interface definitions, documentation and resources. The installer hands the
whole archive to `libs/lazypkg` as `&[u8]`; the reader validates it and extracts
one entry at a time, and `tools/pkg/build.py` builds archives that the reader
accepts. **The two implementations must agree on every rule below, and both
have tests for them** (`cargo test -p lazypkg --all-features`,
`python tools/pkg/test_build.py`).

Companion to [`platform-plan.md`](platform-plan.md) and
[`security-model.md`](security-model.md). The reader is pure `no_std` + `alloc`
and touches no syscall, Messenger interface or filesystem.

---

## 1. Archive layout

```text
manifest.toml            required
bin/<name>.elf           one or more binaries, referenced from the manifest (.wasm for wasm32)
icons/app-16.png         required
icons/app-32.png         required
icons/app-128.png        required
icons/<slug>-16.png      optional, icons for handled file types (also -32 and -128)
idl/*.midl               optional, the app's own Messenger interface definitions
docs/*.md                optional, Markdown documentation (docs/README.md is the entry point)
resources/**             optional, arbitrary app files
```

Any other top-level path is rejected. Files under `bin/` must end in `.elf`
(or `.wasm`; the entry `binary` of a package with `arch = "wasm32"` names a
`.wasm` module, every other arch's an `.elf`),
under `icons/` in `.png`, under `idl/` in `.midl`, under `docs/` in `.md`;
`resources/` is unconstrained. The three `app-*.png` icons must start with the
8-byte PNG signature (`89 50 4E 47 0D 0A 1A 0A`); the reader does not decode
them further.

### Compression

Only two zip compression methods are accepted: **0 (stored)** and **8
(deflate)**. Deflate streams are inflated with an output cap equal to the
declared uncompressed size, and a stream that produces more *or fewer* bytes
than declared is rejected. The builder deflates everything except `.png`
(already compressed), which it stores.

### Container rules

The reader parses the zip container itself and refuses anything it cannot prove
safe:

* zip64 (EOCD sentinels, the zip64 locator, or any `0x0001` extra field) is
  **not supported** and is rejected, never misparsed;
* multi-disk archives are rejected;
* encryption (general purpose flag bit 0) and data descriptors (bit 3) are
  rejected;
* every local header must agree with its central directory record on the name,
  method, sizes and CRC-32, and its data must lie inside the archive and before
  the central directory;
* the end-of-central-directory record is found by scanning backwards over at
  most **64 KiB + 22 bytes** of trailing comment, and only a record whose
  declared comment length reaches the end of the archive is accepted.

### Path safety

Entry names are relative, `/`-separated UTF-8 paths. A name is rejected if it
is empty, longer than 255 bytes, non-UTF-8, contains a NUL or any control
character, contains a backslash, has a drive letter (`C:`), is absolute
(leading `/`), or has a `.` or `..` component. A single trailing `/` marks a
plain directory, which must carry no data. Exact duplicate names are rejected,
and so are two names that differ only in case (the target filesystem may fold
case).

---

## 2. Limits

Mirrored by the public constants in `libs/lazypkg/src/lib.rs`; every one is
checked before any allocation.

| Constant | Value | Meaning |
|---|---|---|
| `MAX_ENTRIES` | 1024 | most entries in a package |
| `MAX_TOTAL_UNCOMPRESSED` | 1 GiB | most bytes all entries may expand to |
| `MAX_ENTRY_UNCOMPRESSED` | 256 MiB | most bytes one entry may expand to |
| `MAX_NAME_LEN` | 255 | longest entry name, in bytes |
| `MAX_MANIFEST` | 1 MiB | largest `manifest.toml` |

A claimed 4 GiB entry is therefore refused cheaply: the declared sizes in the
central directory are checked before any data is read. The caps are generous on
purpose, so a game can carry its data (the Doom port's 28 MiB Freedoom IWAD is a
`resources/` entry); they bound declared sizes, not memory use.

---

## 3. `manifest.toml`

The manifest is parsed with the `toml` crate into `#[serde(deny_unknown_fields)]`
structs, so a typo is an error rather than a silently ignored field. Parsing
tolerates a leading UTF-8 BOM and CRLF line endings, and an empty file is an
error (never a panic). The document must be valid UTF-8 and at most 1 MiB.

```toml
[app]
name = "Paint"                       # display name, 1..64 chars, no control chars
system_name = "org.lazy.paint"       # reverse-DNS id; the install dir and security label derive from it
author = "Valerian"                  # plain string, unverified, 1..128 chars
version = "1.2.0"                    # see "Versions" below
arch = "x86_64"                      # the CPU the programs are built for; pkgd refuses another CPU's package
description = "A tiny raster painter"   # optional, at most 1024 chars
category = "graphics"                # optional menu group, default "accessories"
kind = "application"                 # optional: "application" (default) or "developer-tool" (see "Developer tools")
# shell = true                       # a developer-tool only, and honoured only for the image's own package: the user's shell

[entry]
binary = "bin/paint.elf"             # must exist in the archive
args = []                            # optional list of strings, each at most 256 bytes, at most 16 of them
abi = "native"                       # optional: "native" (default, a LazyOS program), "linux" (a static musl program) or "lazyvm" (a jar)
autostart = false                    # optional: start the app when the user logs in (default false)
resident = false                     # optional: may run with no window, single instance, always in the tray (default false)

[[mime]]                             # zero or more
type = "image/png"
verbs = ["open", "edit"]             # non-empty, each verb [a-z]+ of at most 16 chars
icon = "icons/png"                   # optional prefix: icons/png-16.png, -32 and -128 must then all exist

[permissions]
interfaces = ["os.lazy.clipboard.v1", "os.lazy.fs.reader.v1"]
topics = ["publish:app/org.lazy.paint/#", "subscribe:system/events/open/+"]
files = ["read:$HOME/Pictures/*", "write:$HOME/.apps/org.lazy.paint/*"]
network = []                         # v1: empty or ["outbound"]
develop = false                      # optional: may run apps the user develops (an IDE); default false

[processes.helper]                   # zero to four helper programs, each with a narrower label (see "Process tables")
program = "/system/bin/helper"       # absolute path of the executable that takes the label
interfaces = ["os.lazy.clipboard.v1"]    # a subset of the app's interfaces
network = []                         # empty, or ["outbound"] when the app's own is
files = ["read:/system/share/fonts"]     # each covered by one of the app's rules
```

`[app]`, `[entry]` and their required fields must be present. `[[mime]]`,
`[permissions]` and `[processes.<name>]` are optional and default to empty.
Semantic validation runs in
a separate pass that returns **every** problem as a list, so an installer can
show them all at once.

### Developer tools: `kind = "developer-tool"`

`[app] kind` names the package class: `"application"` (the default when the
key is absent) or `"developer-tool"`. Any other value is a problem. A
developer tool is a package whose calls are chosen at run time by the user or
by a script the user runs (a scripting window, an inspector), so they cannot be
listed; it runs under the label `tool:<system_name>` and is default allow minus
a short reviewed deny list (`libs/devtool`, `docs/devtool-packages-plan.md`).
`lazypkg` validates it this way:

* `category` is `development` or absent (a *shell*, below, may also say `system`);
* `permissions.interfaces` and `permissions.topics` are empty or absent: a tool
  has no list to keep, and a list that looked like a limit would be a lie;
* `[processes.<name>]` is refused: the kernel has only `app:<id>/<name>` child
  labels, and a tool's children keep the tool's own label;
* `network`, `develop`, `files` and `[entry] resident` keep their meaning
  (`network` and `develop` lift entries of the deny list, "What a manifest
  compiles to"). `Manifest::is_developer_tool` and `App::kind` read the class.

**`shell = true`** (`[app]`, a developer tool only) marks the tool as *the
user's shell*: `pkgd` and `init` judge what runs under its label (the shell and
every command typed in it) as the session's owner, which no other labelled
caller is: `pkgctl install|remove|list|inspect`, `powerctl` and a launch of a
built-in program work from it. It is the Terminal's (`os.lazy.terminal`) and
nothing else's: a package asking for it is **refused at install** unless the
image ships it, `pkgd` records it in the app's `confd` row (`Installed.shell`)
only for such a package, and every reader re-checks the row's class and core
origin (`pkgstore::shellrole`). It changes no Messenger rule, never makes the
tool a system caller or lets `elevd` honour a standing approval for it, and
leaves the `xuid` shell role and `pkg.install-devtool` refused. See
`docs/devtool-packages-plan.md` section 10 for the table of every site that
treats a labelled caller differently.

What the deny list enforces: the tool's **Messenger calls**, and those of the
scripts it runs (they inherit its label), are refused the listed interfaces.
Native code the tool runs is not confined by that list: like the Terminal's
programs, it runs with the user's permissions, so the list is not a sandbox
against a program the user chose to run. The consent text says the same.

```toml
[app]
name = "Messenger Playground"
system_name = "org.lazy.playground"
author = "Valerian"
version = "1.0.0"
kind = "developer-tool"

[entry]
binary = "bin/playground.elf"

[permissions]
network = []                         # its Messenger calls may not use the socket service unless "outbound"
```

### Process tables: `[processes.<name>]` (child labels, issue #832)

A child inherits its parent's label, so a helper the app does not trust as much
as itself (a browser's page process, which runs whatever a website sends) would
hold everything the app does. A process table gives that helper a label of its
own, `app:<system_name>/<name>`, that can hold *less*:

```toml
[permissions]
interfaces = ["os.lazy.display.v1", "os.lazy.input.v1"]
network    = ["outbound"]
files      = ["read:/system/share/fonts", "write:$HOME/.apps/org.lazy.web"]

[processes.webprocess]               # the page process: no interface, no network, fonts only
program = "/system/bin/webprocess"
files   = ["read:/system/share/fonts"]

[processes.networkprocess]
program = "/system/bin/networkprocess"
network = ["outbound"]
files   = ["write:$HOME/.apps/org.lazy.web"]
```

* **Fields.** `program` (required) is the absolute path of the executable
  (`/` then `/`-separated segments of `[A-Za-z0-9_.-]`, none `.` or `..`, at
  most 255 bytes), compared byte for byte with the file `execve` runs (the
  end of a `#!` chain, so a bound interpreter such as `/system/bin/busybox`
  captures every script run through it) or with the path as the caller
  spelled it (a bound script). It must be a Linux-ABI program: `execve` of a
  native one (the short list in `kernel/src/process/linux/native.rs`) starts a
  child instead of replacing the image, and `spawnv` from a native app only
  inherits; neither enters the label. A path that does not match (an alias, a
  differently spelled name) silently enters nothing and the helper keeps the
  app's label, so spell the program as the launcher does and check a traced
  run for `LABEL:ENTER`. `interfaces`, `network` and
  `files` have exactly the meaning and syntax of the same fields of
  `[permissions]`; there is no `topics` (a child owns no `app/<id>/`
  namespace) and no `develop`. Unknown fields are errors.
* **Names.** `<name>` is `[a-z0-9]` then `[a-z0-9_-]`, at most 24 bytes, so
  `app:<system_name>/<name>` always fits the kernel's 160-byte label. At most
  4 tables; two of them may not name the same `program`. The kernel's label
  table never forgets a label, so it also refuses (`ENOMEM`) a ninth distinct
  child name for one app until the next boot: do not rename tables between
  versions.
* **Never wider than the app.** Every `interfaces` entry must be one of the
  app's own `permissions.interfaces`; `network = ["outbound"]` needs the
  app's `outbound`; every `files` rule must be *covered* by one of the app's
  rules: the same verb (`write:` does not cover `read:`: list both), and the
  app's path is the child's or a directory above it, segment by segment (an
  app `*` matches any one child segment; a child `*` under an app literal is
  wider, so refused). Anything else is a manifest problem and the package is
  refused at `Inspect` and `Install`. `libs/lazypkg/src/processes.rs` and
  `tools/pkg/pkgmanifest.py` hold the same rules and run the shared cases.
* **What it compiles to.** `pkgstore::rules::children` compiles each table
  like the app's own entries (an interface allows every method and the names
  it is served under, `outbound` allows the socket interface), without the
  baseline and without topics. Its `files` compile
  (`pkgstore::filerules`) to the file gate's rule ids plus the confine marker
  (`filepolicy::confine_id()`), which is what makes the label a sandbox: the
  kernel judges every path the process touches against them (see the next
  point). An app with process tables also holds its own and its children's
  file ids, minus the marker (`pkgstore::rules::installed`), so the kernel can
  check at load that each id of a child is one the app holds
  (`acl::covered_by`, which ignores the marker: it only narrows). `pkgd` loads
  the app's label first and then each child with its `program` (`LoadLabel`,
  `idl/policy.midl`).
* **The kernel rule** (`docs/architecture/ipc-security.md`, "Child labels"):
  a task of `app:<system_name>` that `execve`s the `program` takes the child
  label (same uid, gid, capabilities and session); a call by the child needs
  its own rules *and* the app's to allow it; a child owns no names and topics
  and may not start programs (`execve`, `fork`, `vfork`, `spawnv`: `EPERM`);
  removing the app revokes its children, and an upgrade that drops a table
  drops its label.
* **Files and network are enforced for a process table.** A child label is a
  confined label (`docs/architecture/process-sandbox.md`): the VFS refuses a
  path no `files` rule covers (`EPERM`, audited), `socket(AF_INET)` needs the
  child's `outbound`, a named `AF_UNIX` socket a `write` rule, and its
  signals stay inside the process. The app's own `files` are still consent
  text (the app is not confined). An `execve` into a child label is refused
  while the task's slot holds Messenger handles (they would survive into the
  helper); a helper started by a fork holds none.
* A development run (`dev:` label) does not get child labels; its helpers
  inherit the development label.

### Field grammar

* **`system_name`** — reverse-DNS: lowercase ASCII letters, digits and `-`
  inside labels, labels separated by `.`, at least three labels, no label
  starting or ending with `-`, at most 128 bytes.
* **`version`** — a [version](#versions): two to four dot-separated numbers,
  optionally followed by `-` and a pre-release (`1.2.0`, `1.2`, `2.0.0-rc.1`).
* **`arch`** — the CPU the package's programs are built for, spelled as in
  the target table (`build_support/target.rs`: `x86_64`, `aarch64`,
  `wasm32`): 1 to 16 of `[a-z0-9_]`, a letter first. `pkgd` (and the IDE's
  pre-check) refuses a package for another CPU than the running kernel's
  with a problem that names both ("the package is built for aarch64 and
  this system runs x86_64"), and at boot leaves an installed one of another
  CPU unloaded (`RECONCILE:FAIL`), and `init` neither lists nor starts it
  (`APPS:REFUSE`). Every package this tree builds names it:
  the checked-in trees say `x86_64` and the image build stamps the CPU it
  builds for (`LAZYOS_ARCH`). Absent means `x86_64`, only because the
  outside LazyRAD packager does not write it yet.
* **`category`** — absent or one of `accessories`, `development`, `games`,
  `graphics`, `internet`, `office`, `system`, `utilities` (lowercase). Absent means
  `accessories`; anything else is an error. The menu groups apps by it.
* **MIME `type`** — `type/subtype` using `[a-z0-9.+-]` only.
* **`interfaces`** — each matches `[a-z0-9]+(\.[a-z0-9]+)*\.v[0-9]+`.
* **`topics`** — `publish:` or `subscribe:` followed by `/`-separated segments
  of `[a-z0-9_.-]+`, `+`, or a final `#`. A segment made only of dots (`.`,
  `..`) is refused here and by the kernel.
* **`files`** — `read:` or `write:` followed by a path whose segments are
  `[A-Za-z0-9_.-]+` or `*`, with no `..`. The path is absolute (`/...`) or
  starts with `$HOME/`, the home directory of the user running the app.
  `$HOME` may only be the **first** segment: `read:$HOME/Documents/*` is fine,
  `read:/x/$HOME/y`, `read:$HOME/$HOME/y` and a bare `read:$HOME` are errors.
  An app's own per-user folder is `$HOME/.apps/<system_name>/`. A rule
  naming a directory covers everything inside it, so
  `write:$HOME/.apps/<system_name>` grants the whole folder without a
  wildcard (there is no `**`). An absolute path under a home directory
  (`/home/...`, or the legacy `/data/home/...`) is an error pointing at
  `$HOME` (`REJECT_ABSOLUTE_HOME`, on in both `libs/lazypkg/src/files.rs` and
  `tools/pkg/pkgmanifest.py` since F5; LazyRAD's packager writes
  `$HOME/.apps/<id>`).
* **`network`** — empty or exactly `["outbound"]`.
* **`develop`** — absent or a boolean, default `false`, under `[permissions]`.
  `true` lets the app run other apps the user is developing under *their*
  permissions (an IDE's Play, issue #529; see "Development runs" below). The
  consent screen lists it as a high-risk permission: "Run apps you are
  developing, with permissions you approve".
* **`entry.abi`** — absent, `native`, `linux` or `lazyvm`. The ELF header cannot tell a LazyOS
  program from a static musl one (both are static x86_64 executables), so the
  package says which personality `init` must start it under (`spawnv`'s Linux personality).
  `lazyvm` (LOS-02, [`agents/lazyvm.md`](agents/lazyvm.md)) makes `entry.binary` a `.jar`
  (under `resources/`, the one top-level directory that takes any file) that `init` runs
  with the shared `/system/lazyvm/bin/lazyvm-ui -Xbootclasspath:/system/lazyvm/lib/lazyrt.jar
  -jar /apps/<install_dir>/<binary> <entry.args>`, in the Linux personality, under the app's
  own label: the package carries no program, and only images built with `LAZYOS_LAZYVM=1`
  can run it.
* **`entry.autostart`** — absent or a boolean, default `false`. A user package
  that sets it shows "starts when you log in" on the consent screen and is
  started only after consent, and only in the sessions of the user who
  installed it (`Installed.installer`): a core package, or one an
  administrator installed for the machine through `elevd`
  (`Installed.machine_wide`), starts for everyone. A row recorded before the
  field existed has installer 0 and starts for nobody until the app is removed
  and installed again (a plain reinstall of the same version is refused with
  `EEXIST`); a row `provision`'s `Keep` promoted to core earlier keeps
  starting for everyone, as it did. Only the user who installed an app (or a
  system caller, `elevd` after an administrator approved) replaces or removes
  it: `Install` over, and `Remove` of, another user's or a machine-wide app
  are `EPERM`. The app's file types are registered with `mimed` under the same
  owner (`Register.owner`, `0` for core and machine-wide apps): `Open` sends a
  user only to the machine's apps and their own.
* **`entry.resident`** — absent or a boolean, default `false`. A resident app
  may run with no window, runs once per session and always has an icon in the
  taskbar ([`tray-plan.md`](tray-plan.md) §5; `init` reports it as
  `AppInfo.resident`). It implies the permissions such an app needs, so
  `interfaces` stays about what the app does: the interfaces
  `os.lazy.shell.tray.v1` and `os.lazy.init.app.v1` and the topic
  `subscribe:session/+/shell/tray` (the tray generation the client library
  follows to re-register after a shell restart). They are ordinary requested
  permissions (`pkgstore::resident`): the consent screen lists each with its
  explanation, after the manifest's own, plus the low-risk line "Keeps running
  in the background and shows an icon in the taskbar" (kind `resident`); they
  count toward the 24-entry limit and are loaded only by an `Install` after
  consent. Listing one of them explicitly as well adds no second row or rule.
  Often combined with `autostart`: `init` then starts it with `--background`
  at login (no window until it is opened again; docs/tray-plan.md section 5,
  issue #928), and with no flag from the menu.
* **`entry.binary`** and every MIME `icon` prefix must resolve to files in the
  archive.

### Versions

`lazypkg::Version` (`libs/lazypkg/src/version.rs`) parses and orders versions;
`tools/pkg/pkgmanifest.py` has the same rules.

```text
version  = core [ "-" pre ]
core     = number ( "." number ){1,3}        two to four numbers
number   = "0" | [1-9][0-9]*                 below 65536, no leading zero
pre      = ident ( "." ident )*
ident    = [0-9A-Za-z-]+                     an all-digit ident has no leading zero
```

A version is at most 64 bytes. There is no `+build` part. The ordering is
semver's:

* numbers compare as numbers: `1.10 > 1.9`;
* a missing number counts as `0`, so **`1.0` and `1.0.0` are the same
  version** (neither is an upgrade of the other), although the install
  directory keeps the text as written;
* a pre-release comes before its release: `1.0.0-rc1 < 1.0.0`;
* two pre-releases compare identifier by identifier (semver §11): numbers as
  numbers, other identifiers in ASCII order, numbers before other identifiers,
  and a shorter list before a longer one that starts with it
  (`1.0.0-alpha < 1.0.0-alpha.1 < 1.0.0-beta < 1.0.0-beta.2 < 1.0.0-beta.11 < 1.0.0-rc.1`).

The manifest and version cases both validators must agree on live in
`libs/lazypkg/tests/cases/manifest.toml`; `cargo test -p lazypkg` and
`python tools/pkg/test_build.py` both run them. A new rule gets a case there.

---

## 4. The public API

```rust
pub struct Package<'a> { /* validated archive plus parsed manifest */ }
pub struct Manifest { pub app: App, pub entry: Entry, pub mime: Vec<MimeHandler>, pub permissions: Permissions,
                      pub processes: BTreeMap<String, Process> }   // [processes.<name>], issue #832
pub struct EntryInfo<'a> { pub name: &'a str, pub size: u32, pub compressed_size: u32, pub crc32: u32, pub is_dir: bool }

impl<'a> Package<'a> {
    pub fn open(bytes: &'a [u8]) -> Result<Package<'a>, OpenError>;
    pub fn manifest(&self) -> &Manifest;
    pub fn entries(&self) -> impl Iterator<Item = EntryInfo<'a>> + '_;
    pub fn read(&self, name: &str) -> Result<alloc::vec::Vec<u8>, ReadError>;
    pub fn digest(&self) -> [u8; 32];        // SHA-256 of the whole archive
    pub fn install_dir(&self) -> alloc::string::String;
}

/// Parse and validate a stored `manifest.toml` outside an archive (file
/// existence is not judged); `pkgd` uses it to rebuild an installed app's
/// policy and MIME registrations at boot.
pub fn parse_manifest(text: &str) -> Result<Manifest, ManifestError>;

impl App {
    pub fn category(&self) -> Category;              // absent: Category::Accessories
    pub fn parsed_version(&self) -> Option<Version>; // Some for every validated manifest
}
// `Entry::autostart: bool` and `Entry::resident: bool` are plain fields (absent: false).

pub enum Category { Accessories, Development, Games, Graphics, Internet, Office, System, Utilities }
pub struct Version { /* parsed text; Ord/Eq as in "Versions" above */ }
impl Version {
    pub fn parse(text: &str) -> Result<Version, VersionError>;
    pub fn as_str(&self) -> &str;
    pub fn prerelease(&self) -> Option<&str>;
}
```

`Package::open` returns either a fully validated package or an error; no
partially filled state is exposed. `read` verifies the entry's size and CRC-32
against the central directory.

`install_dir` is `<system_name>/<version>-<first 8 lowercase hex chars of
digest>`, the install directory relative to `/apps`.

### Errors

Every error is an `enum` with a one-line `Display`, because the installer shows
it to a user. Examples:

```text
not a zip archive: no end-of-central-directory record
zip64 archives are not supported
entry "bin/../x" contains a `.` or `..` component
entry "bin/app.elf" differs only in case from another entry
too many entries: 1025 (maximum 1024)
the package expands to 1073741825 bytes (maximum 1073741824)
manifest: app.system_name "Bad" is not a reverse-DNS name; app.version "1" must have two to four numbers
```

Manifest problems are collected in `OpenError::Manifest(ManifestError)`, whose
`problems()` lists each one.

---

## 5. Building a package

```bash
python tools/pkg/build.py path/to/tree --out dist
# -> dist/org.lazy.paint-1.2.0.lzp
```

The source tree is exactly the layout in §1. The builder runs the same
structural and manifest checks as the reader and fails with a list of every
problem it found, so mistakes are caught before the OS ever sees the archive.
See [`../tools/pkg/README.md`](../tools/pkg/README.md).

### Icons

The checked-in packages' `icons/app-{16,32,128}.png` come from the Breeze icon
theme the image ships ([`icon-themes.md`](icon-themes.md)):
`xui-app/crates/app-icons` lists each package directory with the freedesktop
icon name its job has (`utilities-terminal`, `x-office-document`; an app with
none of its own takes its menu category's, `applications-games`), and renders
all three sizes from the theme tree. A new package adds its line to `PACKAGES`
(`tools/xui/new_app.py` writes its category's icon; a test fails for a core
package without one) and reruns:

```bash
cargo run --manifest-path xui-app/Cargo.toml -p app-icons
```

## 6. Fuzzing

`libs/lazypkg` exposes `fuzz::run` behind the `fuzz` feature: it opens the input
as a package and, on success, reads every entry and calls `digest` and
`install_dir`. It must never panic. The seeded tests (mutated valid archives,
random bytes, and every truncation of a valid archive) run under plain
`cargo test`; `fuzz/fuzz_targets/lazypkg.rs` is the libFuzzer target and
`fuzz/seeds/lazypkg/` the checked-in corpus. See
[`../tools/pkg/README.md`](../tools/pkg/README.md).

---

## 7. Installing: `pkgd`

`pkgd` (`user/src/bin/pkgd.rs`, `/system/bin/pkgd`) is the only task that installs and
removes applications. It serves `os.lazy.pkgd.v1` ([`idl/pkgd.midl`](../idl/pkgd.midl),
[reference](idl/os.lazy.pkgd.v1.md)) and `init` starts it after `confd` and
`mimed`. Its pure logic (policy compilation, the permission explanation table,
the audit chain, install paths, who may ask for what) is `libs/pkgstore`, which
has host tests; the service is the thin syscall layer on top.

`pkgctl` (`/system/bin/pkgctl`) is its command line, and makes the same calls a GUI
installer does:

```text
pkgctl inspect /system/share/samples/pkgdemo.lzp     # what it declares and asks for; changes nothing
pkgctl install /system/share/samples/pkgdemo.lzp
pkgctl remove org.lazy.counter
pkgctl list
```

### Where things live

| What | Where |
|---|---|
| The extracted package | `/apps/<system_name>/<version>-<digest8>/` (the `install_dir`), `manifest.toml` included as received |
| Its documentation | `/docs/apps/<system_name>/`: the package's `docs/**.md`, listed by the Docs app next to `/docs/os` |
| One record per installed app | `confd` key `sys/apps/<system_name>`: the generated `Installed` record, encoded once |
| The app's policy | the kernel, label `app:<system_name>` (`acl_load`); memory only, so replayed at startup |
| The app's file types | `mimed`, registered with the app id `<system_name>` |
| The audit trail | `/logs/pkg.log`, plus `system/events/pkg/<op>` events; `logd`'s rotation and budget leave it alone |

All three directories are on the ext2 OS volume (`docs/architecture/filesystem.md`):
`/apps` and `/docs/apps` are 0755 root, written only by `pkgd`; `/logs` is 0750
root. At startup `pkgd` probes that it can create and write in each (as `confd`
probes `/conf`); when it cannot (a recovery boot with a read-only `/`) it still
answers `Inspect` and `List` and refuses `Install` with "Applications cannot be
installed: <why>" (`PKGD:STORE:ABSENT reason="<why>"` on serial). Nothing is
written under `/data` any more; apps an F3 image installed in `/data/apps` are
not listed until F7 migrates them.

The documentation is copied whole: on install `pkgd` writes it to
`/docs/apps/<system_name>~new` together with the extraction, and only once the
app is active does it replace the live directory (live → `<system_name>~old`,
`~new` → live, then the old tree is deleted), so the pages never describe a
half-upgrade. `~` and not `.new`, because `.new` is a valid `system_name` label.
A stop between those steps is repaired at the next start
(`PKGD:DOCS:REPAIRED n=<k>`): a complete `~new` copy becomes live, a partial one
is deleted. Removal deletes the directory; every deletion is confined to
strictly below `/apps` or `/docs/apps` (`pkgstore::tree::deletable`). The same
`pkgstore::tree` code runs in `pkgd`, in the host tests (an in-memory tree, and
1 000 install/upgrade/remove cycles on `libs/ext2fs` with its fsck checker) and
in the kernel suite (`ext2_suite::pkg_tree`, the same soak through the VFS).

### `Inspect` and `Install`

`Inspect(path)` reads the whole file (at most **256 MiB**, streamed in 1 MiB
ranges with the native `read_at` syscall so the kernel never holds the whole
package; it may then expand to `MAX_TOTAL_UNCOMPRESSED`), opens it with
`lazypkg`, and fills `PackageInfo`. A
package that fails validation is *not* an error: every problem is in
`PackageInfo.problems`, so an installer can list them all. Permissions are
expanded through the explanation table (`pkgstore::explain`, keyed by MIDL
interface name; a test fails when `idl/` declares an interface the table does
not know): one entry per interface, topic, file rule and `network` entry, each
with a risk (`low`/`medium`/`high`) and a one-sentence explanation. An interface
the table does not know is `high`: "An interface this system does not know:
<name>". A file rule's risk depends on where it points: the app's own
`$HOME/.apps/<system_name>/` folder is `low` to read or write; other personal
data (anything else under `$HOME`, or under `/home`) is `low` to read and
`medium` to write; anywhere else is `medium` to read and `high` to write. At most 24 permission entries are allowed, so the consent screen can
list every one of them.

`Install(path)` never trusts an earlier `Inspect`: it re-checks the caller,
re-reads and re-validates the package, then **builds everything before
switching**:

1. extract every entry under the new install directory (directories first, each
   file written, its size verified and its mode set with the native `chmod`,
   syscall 32: `0755` for files under `bin/`, `0644` for everything else,
   because native spawn needs an `x` bit, root included; see
   `pkgstore::layout::file_mode`);
2. record the `Installed` row in `confd`;
3. register every `[[mime]]` verb with `mimed` (`Register(mime, <system_name>, verb)`);
4. compile and load the policy (`load_label("app:<system_name>", rules)`),
   then each declared child label (`[processes.<name>]`, issue #832) with
   the program that enters it; a child the kernel refuses undoes the others;
5. append the audit record and publish `system/events/pkg/install`.

A failure at any step undoes the earlier ones and says which step failed
("Installing failed while writing bin/app.elf: no space left"). Installing the
same `system_name` at the same digest is refused; a different digest is an
**upgrade**: the new directory is installed beside the old one, the row and
policy switch, and only then is the old directory deleted (and the file types the
new version no longer handles are withdrawn). `Remove(system_name)` asks `init`
to stop every running instance (`init.Stop`), withdraws the file types
(`mimed.Unregister`, which hands a type back to the handler it replaced), revokes
the policy (an empty `load_label`, which takes the app's child labels with it),
deletes the install directory and the record, and audits it. User data under
`/home` is never touched. An upgrade revokes the child labels the new version
no longer declares (`POLICY:CHILD:DROPPED`).

Files larger than the 1 MiB a single `write_file` takes are written as one
`write_file` plus `append_file` (native syscall 28) per further MiB.

### Privilege and who may ask

`pkgd` is spawned by `init` with `init`'s identity: **root with every capability
but raw input**. The privilege is needed and is the reason this is one small
service: `CAP_IPC_CONTROL` for the kernel's `acl_load`, uid 0 for `/apps`,
`/docs/apps` and `/logs/pkg.log`, and `CAP_SETUID` for the `sys/` part of
`confd` and `mimed`'s `Register`/`Unregister`.
Because it is root, it checks every request against the kernel-stamped identity
of the sender (`pkgstore::access`). Privilege is a capability or `elevd`'s
identity, never a uid: a *system* caller is a service holding `CAP_SETUID`
(which `init` never stamps on a login session) or `elevd`
(`elevpolicy::is_elevd`):

* only a system caller or the owner of a login session may `Install` or
  `Remove`; a task carrying an app label never may;
* a package of kind `developer-tool` may be installed or updated only by a
  system caller (`pkgstore::access::may_install_developer_tool`): the boot-time
  install of the image's own core packages, or `elevd` after an administrator
  approved it on the trusted prompt. The owner of a login session, an
  administrator included, is refused directly with "a developer tool can only be
  installed after an administrator approves it; ask an administrator to install
  it", and so is a labelled task. This is checked in addition to the rule
  above. Removing a tool is an ordinary `Remove`. As built (phase T3,
  `pkgstore::toolgate`): `elevd` asks for it as `pkg.install-devtool` (the
  plain `pkg.install` and `pkg.update-core` refuse a tool, the new one
  refuses anything else), `InstallApproved` carries `devtool` so `pkgd`
  decides again, and the row it writes has `kind = developer-tool` and is
  machine-wide; at boot `pkgd` loads a tool row only with that mark and when
  the stored manifest agrees with the row, and `init` lists and starts it
  under `tool:<system_name>` on the same condition. The audit record of the
  install says `developer tool`, a refusal is audited as `denied`, and
  `pkgctl list`/`inspect` print the kind. The prompt leads with
  `devtool::CONSENT_TEXT` (a shell tool's `devtool::SHELL_CONSENT_TEXT`), says
  the tool is installed for all users (its row is machine-wide and its
  autostart opens in every session) and names `with network` / `with develop`
  when the package declares them. **A core
  developer tool** (the Playground, in a `LAZYOS_DEVTOOLS=1` image) is updated
  with the same `pkg.install-devtool`: `elevd` and `pkgd` allow a tool package
  to replace a core package only when the installed copy is a tool too
  (`toolgate::core_class_change`), and the prompt says `Update`. A core
  package never changes class: a tool package over a core application, or an
  application over a core tool, is refused, whichever operation names it, and
  an update cannot add or drop `shell = true` either (`CORE_SHELL_CHANGE`; the
  prompt of a shell tool says "shell tool");
* it reads a package *as root*, so for any other caller it only accepts
  paths that are readable by design:

  ```text
  allowed = system || under(path, /transient) || under(path, /system/share) || under(path, caller_home)
  ```

  `caller_home` is the caller's home from `accountsd`'s `Lookup`. The path is
  normalised first (`//`, `.` and `..` folded; ext2 has no symlinks) and that
  normalised path is the one read, so `/home/user/../admin/x.lzp` is judged as
  `/home/admin/x.lzp`. Anything else is refused with "packages can only be
  installed from /transient, /system/share or your home folder". `elevd`
  applies the asker's own rule before it asks `pkgd` to inspect a file, so
  it never reads a package for someone who could not. There is no "open as
  uid" call, and without this a user could install, and so copy out into
  world-readable `/apps`, a package they cannot read;
* refusals are answered with a structured error (errno-style code plus a
  friendly sentence) and audited as `denied`.

### What a manifest compiles to

`pkgstore::rules::compile` is the one function from manifest to kernel rules, so
the consent screen and the enforcement come from the same data:

* an `interfaces` entry allows every method of the interface and the
  *resolution* of each name it is served under (the interface name, the name
  without `.vN`, and the service name where that differs, e.g.
  `os.lazy.accounts.v1` is served as `os.lazy.accountsd`);
* **an app serving other apps:** an app may advertise only interfaces of its
  own domain, `<system_name>.<name>.vN`, under its own name
  `app.<system_name>.<name>` (`kernel/src/ipc/policy.rs`), so an `interfaces`
  entry that no part of LazyOS declares, and whose domain could be an app's
  (three labels or more before `<name>`), also allows resolving that `app.`
  name: listing `org.example.watch.status.v1` reaches the app
  `org.example.watch`'s `app.org.example.watch.status`. The consent screen
  shows such an interface as unknown, and the serving app judges each
  caller's label itself;
* a `publish:`/`subscribe:` topic allows each *segment* of the pattern for that
  direction (the kernel authorizes a topic segment by segment, so segments
  granted for different topics combine), plus the topics broker's name and the
  methods the direction needs; the app's own `app/<system_name>/` namespace needs
  no rule; in a per-session topic, `session/+/...` (the MIDL spelling of
  `session/{session}/...`) grants the app's **own** session only, never another
  user's or a wildcard filter over all of them (Files publishes
  `publish:session/+/selection`, issue #488);
* `network = ["outbound"]` allows the socket interface of the network stack;
* `develop = true` allows spawning a child into any `dev:` label
  (`os.lazy.process.label.spawn.v1`, the wildcard method; see "Development
  runs");
* `resident = true` (under `[entry]`) compiles the two interfaces and the topic
  it implies exactly as if the manifest listed them (see `entry.resident`);
* an app's own `files` rules are **consent only**: an ordinary app is not
  confined, so they are recorded and shown, and compile to no rule of its own
  (an app that declares process tables holds their ids so the kernel can
  check its children against them). On `wasm32` they are also the app's
  reach: a WASI program sees only the directories it is started with, so
  `init` derives them at each launch (`pkgstore::preopens`): the install
  directory, then one directory per rule (a file rule gives its parent and
  a file directly under `/` is refused, `$HOME` is the session's), at most
  8 paths and 1 KiB; a rule whose path is
  missing is left out (`INIT:LAUNCH:PREOPEN:MISSING`), one that cannot be
  turned into preopens refuses the launch (`INIT:LAUNCH:PREOPENS:FAIL`). The
  child opens each as itself, under its label, so a preopen grants nothing
  its identity lacks (a rule's `read:` or `write:` is not carried: under a
  preopen the identity decides);
* each `[processes.<name>]` table compiles to a child label of its own
  (`pkgstore::rules::children`, see "Process tables" in section 3): the same
  entries by the same functions, without the baseline, and its `files` and
  `network` are enforced by the kernel's file and `AF_INET` gates.

A **developer tool** compiles the other way round
(`pkgstore::rules::tool::compile`, used by `compile` and `installed` for a
manifest of that kind; `rules::label_of` gives the label, `tool:<system_name>`
against `app:<system_name>`). The kernel's first-match-wins rules are, in
order: one explicit deny of every method (`ANY_METHOD`) for each entry of
`devtool::DENY` that applies, then one allow of every interface and method.
The entries: `os.lazy.keyd.v1`, `os.lazy.keyd.appsecret.v1` and
`os.lazy.accounts.v1` unless the tool is the user's shell (`shell = true`:
it acts as the session user and those services stay the authority);
`os.lazy.messenger.policy.v1` (the label policy
loader, also a capability-gated syscall: defence in depth) always;
`os.lazy.process.label.spawn.v1` unless `develop = true`;
`os.lazy.net.socket.v1`, `os.lazy.net.stack.v1` (name lookups and ping need no
socket) and `os.lazy.mount.v1` (file-server mounts) unless `network =
["outbound"]`. A plain tool is therefore eight denies and the allow-all, nine
rules (the Playground's `PKGD:POLICY:PASS ... rules=11`); `outbound` removes
three and `develop` one. The kernel's raw `AF_INET` gate follows the same
rule for the socket service (`confine::may_open_inet`), so a tool's own native
code gets no socket either unless `network` is declared. No
baseline is added (the allow-all covers it), and
`interfaces`, `topics` and `[entry] resident` add nothing. A tool has no child
labels, and `Develop` refuses one (a `dev:` label is for an app being developed
under its own exact permissions). A host test checks that every denied name is
in `idl/manifest.json`, and `python tools/devtool/check_interfaces.py` (a CI
step) fails when an interface in `idl/` is in neither `devtool::DENY` nor
`tools/devtool/reviewed_interfaces.txt`, so a new interface that carries secrets
or authority cannot become callable by tools by accident.

The consent screen of a tool opens with three kinds of row before the
manifest's own (`pkgstore::explain::tool`): `kind` carries
`devtool::CONSENT_TEXT` (`SHELL_CONSENT_TEXT` for a shell tool), one `risk` row per `devtool::RISKS` entry, then one
`denied` row per deny-list entry in force. These rows do not count against the
24 permissions a package may request.

A label carries at most 256 rules; a manifest that needs more is refused.
The count includes the baseline every installed app gets (`init`'s
`ReportFailure` and its names), so a manifest the consent screen accepts
never fails to install because of the rule limit.

### Audit

Every install, removal and refusal is one line of `/logs/pkg.log`:

```text
<seq> <prev_hash_hex> <hex of the PkgEvent bytes> <sha256_hex over prev_hash||event>
```

`seq` starts at 1 and the first `prev_hash` is 32 zero bytes, so removing,
reordering or editing a line breaks the chain from there on. At startup `pkgd`
verifies the chain and prints `PKGD:AUDIT:PASS n=<count>`; a broken log prints
`PKGD:AUDIT:FAIL <why>`, is kept aside as `pkg.log.bad-<ticks>`, and a new chain
starts with a record that says so. Every event is also published on
`system/events/pkg/<op>` (`install`, `remove`, `denied`, `provision`, and
`develop` / `undevelop` for development runs), which `logd` retains
independently of the file. The chain is tamper-*evident*: someone who can rewrite
the whole file can rebuild it, which is what the published copy is for.

Every record is appended before its request is answered, and `pkgd` serves
`os.lazy.lifecycle.v1` (`docs/shutdown.md`): on `init`'s `Shutdown` it fsyncs
`pkg.log`, prints `PKGD:STOP sync=<ok|none|errno>` and exits, so a power-off
never loses the tail of the chain to `SIGTERM`. It is stopped before `confd`
and `mimed`, which it depends on.

### Development runs: `Develop` and `dev:` labels (issue #529)

An IDE that is itself a package (LazyRAD, `docs/lazyrad-package-plan.md`)
runs the project it edits as a child whose pipes it reads. A child inherits its
parent's label, so without help the project would be judged by the IDE's
permissions. Instead the project runs under `dev:<system_name>`: the kernel
gives that label exactly the installed app's names and topics
(`app.<system_name>.*`, `app/<system_name>/`) and judges every other call by
the rules `pkgd` loaded for it.

1. The IDE builds the project's `.lzp` (as Make LazyOS App would), writes it to
   `/transient` and asks `mimed.Open(path, "develop")`. `mimed` routes the verb
   to the Installer's development consent (`init`'s unlisted
   `installer-develop` row, which starts the Installer with `--develop`).
2. The Installer calls `Develop(path, confirm = false)`. `pkgd` reads and
   validates the package (the `Inspect` source rule), compiles its rules with
   `pkgstore::develop::rules` (the install compilation plus a final catch-all
   deny, so an app that asks for nothing still holds a rule) and checks its
   in-memory approvals: when this session already approved the same or a wider
   set for that label, it loads the rules and answers `approved`, and the
   Installer exits without a window. Otherwise nothing changes and the
   Installer shows "Run <app> from your development environment?" with every
   permission grouped by risk; **Allow** calls `Develop(path, confirm = true)`,
   **Cancel**/`Esc`/closing refuses: `DevelopDeclined(path)` makes `pkgd`
   publish `system/events/pkg/denied` for the package, which stops the waiting IDE.
3. `pkgd` publishes `system/events/pkg/develop` (`detail` is the label) and
   appends it to `pkg.log`; the IDE, subscribed to `system/events/pkg/+`,
   then `spawnv`s the player with `AS_LABELLED "dev:<system_name>"` and
   `personality::STDIO` (its stdout and stderr on the IDE's pipes).

Who may call `Develop` is `Install`'s rule (`may_manage`: a system service or a
session owner, never a labelled task), so the IDE cannot approve itself. Approvals live
in `pkgd`'s memory only, per label and session; when the session logs out
(`system/events/login/end`) `pkgd` revokes its labels by loading an empty rule
set (`PKGD:UNDEVELOP:PASS`, audited as `undevelop`), and the kernel refuses to
spawn into a label without rules, so a revoked or never-approved label cannot
be entered. A restart of `pkgd` (a crash or its heap recycle) forgets approvals,
so at startup it walks the kernel's label table and revokes every `dev:` label
(`PKGD:DEVELOP:RESET revoked=<n>`): no rule set outlives its approval, and the
next Play asks again. `pkgd` subscribes to the logout feed from its first
request, not its first approval. The feed retains only the latest logout, so
whenever it may have missed one (a new subscription, a broker error, no
broker), `pkgd` reconciles its approvals with `logind`'s active sessions and
revokes the rest; when `logind` cannot be asked it revokes them all
(`PKGD:DEVELOP:RECONCILE logind=absent`): a lost logout never leaves a label
approved.
The kernel side is in `docs/architecture/ipc-security.md`. Evidence:
`PKGD:DEVELOP:ASK <label>`, `PKGD:DEVELOP:PASS <label> rules=<n> asked=<0|1>`,
`PKGD:DEVELOP:FAIL <why>`.

A package claiming a core app's `system_name` is refused (`EPERM`): a
development run never owns a built-in app's names.

Known limits: a `develop` rule covers every `dev:` label, so two IDEs share each
other's approved labels; a development run shares the installed app's service
names, so running both at once makes the second registration fail; `files`
rules are consent-only for development runs as for installs.

`pkgctl develop <path>` opens the same consent from a shell. The session
`tools/screenshot/examples/lazyrad_devplay.json` installs a test package of the
IDE with `develop = true` (`tools/lazyrad/devtest.py`) and plays a sample under
its development label.

### Boot, `init` and the menu

The kernel's policy and `mimed`'s registrations live in memory, so at startup
`pkgd` replays every installed app (its stored `manifest.toml`, parsed with
`lazypkg::parse_manifest`) through the same activation an install uses
(`PKGD:RECONCILE:PASS`).

`init` lists installed apps from `confd`, not through `pkgd`: `Remove` calls
`init.Stop`, and `init` is a single task, so `init` waiting on `pkgd` while `pkgd`
waits on `init` would deadlock. They follow the built-ins in `ListApps`
(`AppInfo.installed`; the id is the `system_name`), re-read on every call, and
`Launch(<system_name>)` spawns `/apps/<install_dir>/<binary>` under the
label `app:<system_name>`, with the manifest's `entry.args`, in the Linux
personality when `entry.abi = "linux"`, as the launching session's user with no
capabilities. A restarted app is stamped again, so a crash does not launder the
sandbox. `init` prints `PKGD:LAUNCH:LABEL app:<system_name> pid=<n>`, the label
read back from the kernel.

LazyShell's start menu is re-read each time it opens: one row per
`category` that has a desktop app (the Terminal, the built-in Installer and
Devices are under System), then the apps the user pinned in Settings -> Menu
(`sys/ui/menu`, none by default), then the power rows; resting the pointer
on a category row (or clicking it) opens a submenu beside the menu listing
that category's apps, pinned or not (at most 16 per category; the category
rows scroll with the wheel when they do not fit). Apps `ListApps` marks
`hidden` leave the menu and the desktop's shortcuts, nothing else. Each
installed app's `AppInfo.icon` is its `icons/app-32.png` in the install
directory, which a desktop shortcut to it draws (read with a size cap and a
PNG header check; a missing one falls back to the built-in picture).

`ListApps` lists the core apps first, then the others by `system_name`, each
with its `origin` (`core`, `user`, or `system` for a built-in program),
`category`, `autostart`, `resident`, its MIME `verbs` from the manifest, and `hidden`, which
`init` resolves for the *caller's* uid (`user/<uid>/menu/hidden/<id>`, else the
machine's `sys/menu/hidden/<id>`, `deskmenu::hidden`). A core app also answers to
its bare short id (`Launch("editor")` starts `os.lazy.editor`), so menus and
launchers saved before F5 keep working.

### Core packages (issue #509)

Every desktop app is a package, except three programs that stay unlabelled in
`/system/bin`: LazyShell (the desktop itself), the Installer (`pkgd`'s trusted
UI; `pkgstore::access` refuses every labelled caller) and Devices (it reads the
kernel's device inspection calls, `os.kernel.dev`, which no package permission
can name).

The **Terminal** is a core package too (`os.lazy.terminal`,
`xui-app/packages/terminal`, `kind = "developer-tool"` and `shell = true`,
category `system`), shipped by **every** desktop image (`Tool.always` in
`build_support/devtools_embed.rs`; the Playground, the other tool, is opt-in).
A child inherits its parent's label, so its shell and every command typed in it
run under `tool:os.lazy.terminal`: default-allow Messenger rules, and a caller
`pkgd` and `init` treat as the session's owner because the recorded row says
`shell` (see "Developer tools" above and `docs/devtool-packages-plan.md`
section 10). It has no `[[mime]]` entry: the built-in row it replaced listed a
verb but registered no type with `mimed`.

The **LazyRAD IDE** is a core package too (`os.lazy.lazyrad`,
`xui-app/packages/lazyrad`, category `development`), shipped only in images
built with `LAZYOS_LAZYRAD=1` (`build_support/lazyrad_embed.rs`; its programs
come from `target/lazyrad/` through `tools/xui/core_packages.py`, see
[`lazyrad-package-plan.md`](lazyrad-package-plan.md)). It carries two
programs: `bin/lazyrad.elf` and the player `bin/lrplay.elf`, which Play runs
and Make LazyOS App copies into every package it builds, found beside the IDE
in its install directory. Its data lives in `$HOME/.apps/os.lazy.lazyrad` (the
IDE moves the old `.apps/lazyrad` there once). Because `pkgd` refuses every
labelled caller, the IDE never calls it: Make LazyOS App pre-checks the
package in its own process (`pkgstore::inspect`, the function `Inspect` runs),
stages it in `/transient`, asks `mimed` to open it with the `install` verb
(`init` starts the Installer unlabelled, which shows the trusted consent screen
and calls `pkgd.Install`), follows the `system/events/pkg/install|denied`
event whose `system_name` and digest match, and starts the new app with
`init.Launch`. Its manifest therefore names `os.lazy.mimed.v1`,
`os.lazy.init.v1` and `subscribe:system/events/pkg/+`. The apps LazyRAD builds
are packages with permissions derived from their scripts
([`lazyrad-messenger-plan.md`](lazyrad-messenger-plan.md)).

Play forks `lrplay` on the project being edited, and a child inherits its
parent's label, so the manifest also declares `develop = true`: Play runs the
player under `dev:<system_name>` with the permissions the installed app would
get, after the user approves them on the Installer's consent screen
("Development runs" above, phase B of the plan).

**LazyWriter**, the word processor (`os.lazy.writer`, `xui-app/packages/writer`,
category `office`, issue #533), ships in every desktop image like the Editor:
the cargo bin `writer` is built as `target/xui/xui-writer.elf` and packaged as
`bin/writer.elf`, and `LAZYOS_XUI_AUTOSTART=writer` opens it at boot. It
declares one type, `application/x-lazywriter` (`open`, `edit`), which `mimed`
maps from `.lzw` (a manifest cannot name extensions), so Files opens `.lzw`
documents in it; plain text and Markdown stay with the Editor and Docs.

**Archiver**, the archive manager (`os.lazy.archiver`,
`xui-app/packages/archiver`, category `accessories`,
[`xui-archiver.md`](xui-archiver.md)), ships in every desktop image too: the
cargo bin `xui-archiver` is built as `target/xui/xui-archiver.elf` and packaged
as `bin/archiver.elf`. It declares the archive types `mimed` maps from `.zip`,
`.tar`, `.gz`/`.tgz`, `.xz`/`.txz`, `.zst`/`.tzst` and `.7z` (`open`), and the
clipboard, which carries its drag-and-drop payloads. It is listed in the
start menu's Accessories submenu.

**The pointer scope.** Every package whose app asks for pointer shapes lists
`os.lazy.display.cursor.v1` next to `os.lazy.display.v1`: every app on xui's
`LazyOSBackend` (every core package but the windowless tray applets, plus
emusic and the Counter sample), SRB2Kart, which calls `SetCursor` itself, and
every LazyRAD app (`LazyOsPlatform::script_permissions` adds it to what the
packager derives, `PLAYER_CURSOR`). Doom declares it too, from the first
cursor API, though it never calls `SetCursor`; Quake, a bare client window
like Doom's, does not declare it. The scope is the ACL scope of `SetCursor`, the call that sets the mouse pointer's shape over an app's own
windows (`idl/display_cursor.midl`, [`cursor-plan.md`](cursor-plan.md)). It is
declared, not implied by the display interface; the consent screen says
"Change the mouse pointer over its own windows" (low risk). An app without it
keeps the arrow: xui apps stop asking after the first refusal, and a traced
run (`LAZYOS_LABEL_TRACE=1`) shows one `LABEL:DENY` for it.

* **Sources.** `xui-app/packages/<short>/`: `manifest.toml`
  (`system_name = "os.lazy.<short>"`, `bin/<short>.elf`, `abi = "linux"`,
  `args = ["--client"]`, a `category`, `[[mime]]` mirroring `mimed`'s defaults,
  and the complete `[permissions]`), `icons/` (rendered from the Breeze theme by `xui-app/crates/app-icons`) and
  `docs/*.md`.
* **Permissions come from evidence.** An image built with
  `LAZYOS_LABEL_TRACE=1` prints one `LABEL:DENY label=<label> iface=<id>
  method=<id>` (or `resolve=<name>`, `topic=<name>`) line per call the kernel
  refuses a labelled task; map interface ids with `idl/manifest.json`. The
  session `tools/screenshot/examples/core_apps.json` launches every core app.
* **Build.** `tools/xui/build.py` (or `tools/xui/core_packages.py` alone) builds
  each package twice into `target/pkg/core/`, with `autostart = false` and
  `= true` (`autostart/`), and lists them in `core.lst`; the version is the root
  `Cargo.toml`'s. The archives are reproducible, so an unchanged app keeps its
  digest. `build_support/core_packages.rs` embeds one variant per app as
  `/system/packages/<system_name>.lzp`, picking the `autostart` one for the apps
  `LAZYOS_XUI_AUTOSTART` names (stems such as `sysmon` or system names; the
  built-in Devices is read from the same list by `user/build.rs`; the Terminal's
  `term` is the package `terminal`),
  and writes `/system/packages/index` (`<system_name> <version> <sha256>
  [autostart]` per line). Everything goes through the image manifest, so an
  in-place update replaces a changed package and deletes a dropped one.
* **"Core"** means the `system_name` is shipped in `/system/packages`, whoever
  installed the current version. The row caches it (`Installed.origin`).

**Provisioning.** After reconciliation `pkgd` (`user/src/bin/pkgd/provision.rs`,
decisions in `pkgstore::provision`):

1. lists `/system/packages/*.lzp` and reads the index (an archive the index does
   not describe is opened to learn it);
2. compares the stamp `sha256(sorted (system_name, digest))` with
   `sys/pkgd/provisioned` in `confd`: equal, with a core row for every shipped
   app, means nothing to do;
3. otherwise installs what is missing, upgrades a row at another digest whose
   version is not newer than the shipped one (`1.0` = `1.0.0`), keeps a newer
   version the user installed (`PKGD:PROVISION:KEEP sn=<..> installed=<v>
   shipped=<v>`), records an already-installed shipped app as core, and turns a
   core row the image no longer ships into a user row (it stays installed and
   becomes removable). A package that fails is reported
   (`PKGD:PROVISION:FAIL sn=<..> reason=<..>`) and the others go on; it has no
   row, so the next boot tries again;
4. writes the stamp and prints `PKGD:PROVISION:DONE installed=<n> upgraded=<n>
   kept=<n> failed=<n>`.

Every step is audited in `pkg.log` as `op=provision`. The packages that open at
login go first; once they are in, `pkgd` announces `ready` on
`system/events/pkg/provision` through `init`'s broker, and `done` at the end.
The pass runs before the desktop, at the console, so its disk work never
slows a session down: `init` waits for `done` (bounded at 3 min,
`INIT:AUTOSTART:WAIT pkgd`, then `INIT:AUTOSTART:READY` or
`INIT:AUTOSTART:PARTIAL`; no wait when the image has no running `pkgd`)
before it opens the shell and then the apps whose manifest sets `autostart`,
core first, then by `system_name`; hiding does not stop an app from
autostarting. It watches the announcements instead of calling
`Provisioned()` because `pkgd` answers requests only between two packages.
`xuid`, which the kernel starts, leaves the console on screen until then: it
polls `Provisioned()` with a deadline, prints the count installed so far, and
binds the display after `XUID:PROVISION:DONE` (or `ABSENT`, `TIMEOUT`;
`user/src/bin/xuid/provisioning.rs`). `Install` and `Remove` are refused with
`EAGAIN` until the pass is over; `Provisioned()` answers throughout, its
counts growing as the pass goes.

Provisioning one package is one install: read into the buffer `pkgd` keeps
(sized once for the largest archive), then each file unpacked to disk as it is
inflated, through one 1 MiB window (`lazypkg::Package::read_chunks`) that the
heap recycles, so a pass over the whole set grows the heap by about the
largest archive alone, whatever its files expand to
(`libs/pkgstore/tests/provision_memory.rs`, which CI's xui workflow runs on
the real core set). On a fresh image the pass writes
every app to disk; the time it takes is the OS volume's write speed.

**Refusals.** `Remove` of a core app is refused for everyone, root included, with
`EPERM` and "<name> is part of LazyOS and can't be removed; you can hide it from
the menu in Settings", audited as `denied`. Installing a version of a core app
older than the shipped one is refused the same way; a newer one installs over it
and stays core. The namespace `os.lazy.*` (and the bare `os.lazy`) is reserved for
the image: `Install` and `Develop` refuse (`EPERM`, "the name ... is reserved for
LazyOS") a package named in it that the image does not ship and that has no
installed row (a retired core app that was demoted to a user app keeps its
updates), because other apps resolve `app.os.lazy.*` to whoever holds that label
(`pkgstore::reserved`).

**Replacing a core app** is a system change (docs/accounts-plan.md U2, 3.3).
`Install` refuses it from a session and from `elevd` ("<name> is a core app:
replacing it needs an administrator (elevd pkg.update-core)"); the Installer
then asks `elevd` for `pkg.update-core`. `elevd` has `pkgd` inspect the file,
shows the app, both versions, the author (unverified) and the permissions by
risk on the trusted prompt, and once an administrator approved calls
`InstallApproved(path, digest, core)`, which `pkgd` takes from `elevd` alone:
it installs only bytes whose SHA-256 is the inspected `digest` (a file
swapped after the approval is refused), replaces a core app only with `core`
(`pkg.update-core`) and refuses `core` for a package that is not one
(`user/src/bin/pkgd/approval.rs`). A `CAP_SETUID` service may still replace
a core app with `Install`.

### Sample package and end-to-end check

`tools/pkg/samples/counter/` is the Counter demo as a package
(`system_name = "org.lazy.counter"`, `abi = "linux"`, requesting exactly the
interfaces the app resolves, `os.lazy.display.v1`, its pointer scope
`os.lazy.display.cursor.v1` and `os.lazy.input.v1`).
`python tools/pkg/build_samples.py` (run by `tools/xui/build.py`) builds it into
`target/pkg/pkgdemo.lzp`, which the root `build.rs` embeds as
`/system/share/samples/pkgdemo.lzp`. It is a user package, not a core one, so it
can be installed next to the core Counter (`os.lazy.counter`) and removed.
Its icons, like every packaged app's, are generated by `xui-app/crates/app-icons` (§5, Icons). The visual check is
`tools/screenshot/examples/pkg_install.json`.

### Limits worth knowing

* The package file limit is 256 MiB. `pkgd` holds the package and a 1 MiB
  window of the entry it is unpacking in its heap, so installing the Doom package
  needs about its archive's size, and the user heap never reuses blocks over
  1 MiB, so `pkgd` restarts itself (`PKGD:RECYCLE`, `init` starts a new one) once
  its heap has grown by 32 MiB *beyond its package buffer* (the largest package
  it has read, which it keeps: `pkgstore::recycle`) and it is idle. Counting the
  buffer made a package over 32 MiB (the WebKit browser's is 44 MB, and so is LazyWeb's) restart every
  fresh `pkgd` after one step until `init` gave up, so the buffer is allowed on
  top. It stays allocated until the next restart. A client that connects during
  that moment retries (`pkgctl` does).
* Topic permissions are per segment (see above) and file permissions are not
  enforced; both are the kernel's current granularity, not the compiler's.
* An upgrade does not stop running instances; they keep running from memory and
  the next launch uses the new version.
* Every installed app may call `init`'s `ReportFailure` (and resolve `init`)
  without asking (`pkgstore::rules::installed`, issue #549): it only gives the
  app's own "stopped unexpectedly" notice its reason, so it needs no consent.
  An app that fails while starting is not restarted; the desktop shows one
  notice instead. There is no other implicit grant.

## 8. The installer app

The GUI installer (`xui-installer`, `xui-app/src/bin/installer.rs`) is an
unprivileged `pkgd` client. It opens on the installed list: one row per app
(name, version, system name) with a `Remove` button, the apps the user
installed first, plus `Install a package…` and `Refresh`. A core app
(`Installed.origin = core`) shows a "Built-in" badge instead of `Remove`, and
the model refuses a removal request for it whatever sent it
(`INSTALLER:REMOVE:REFUSED <system_name>`, with `pkgd`'s wording). Installing is
a four-step wizard with a step header and a `Back` / `Next` / `Cancel` bar:

1. **Choose**: a path field and `Browse…`, which opens a file picker (xui's
   `FileDialog`) filtered to `.lzp` (case-insensitive, so `PKGDEMO.LZP` is
   listed; an `All files` filter is one click away). The picker starts in the
   user's `$HOME`, one of the places `pkgd` lets an unprivileged caller install
   from (the other is `/transient`; see the source rule above). A picked path
   goes through the same absolute-path check as a typed one. `Next` asks `pkgd`
   to inspect it; a failure stays on this step with the reason.
2. **Review**: the package's name, version and `Author (unverified)`, its
   description, the install directory, the short archive digest (so the same
   archive can be recognised later) and the MIME types it handles. When
   `PackageInfo.problems` is non-empty the problems replace the MIME types and
   `Next` is disabled: a broken package never reaches the consent.
3. **Permissions**: the consent itself, the requested permissions **grouped by
   risk (high first)** with the friendly explanation `pkgd` supplied. A package
   that replaces a core app says "Updates built-in app <name>" (a lower version
   than the shipped one is refused by `pkgd`, whose error the wizard shows), and
   one whose manifest sets `autostart` says "Starts when you log in". `Install`
   forwards the user's yes to `pkgd`; it is never the focused button, so a
   second `Enter` after Review cannot consent by accident. A failed install
   comes back here with the error.
4. **Install**: progress while `pkgd` works, then the result and `Finish`.

`Back` walks one step back (leaving Review drops the inspected package but keeps
its path in the field), and `Cancel` (or `Esc`) leaves the wizard for the list.
Opening a `.lzp` from Files or the desktop passes its path as the app's
argument, so the wizard starts at Review.

Everything the package declares is untrusted: the installer strips control
characters and elides long names, explanations and problems before showing
them, and it never treats an `Inspect`/`Install` reply as trusted. A missing
`pkgd` is a friendly banner, not a crash, and a package is only ever shown as
installed after `pkgd`'s `Install` reply confirms it.

Keyboard and mouse both reach every action: `Tab` cycles focus, `Enter`
activates, `Esc` cancels/backs out, and `q` quits from the list. A screenshot
session can follow the flow from the serial markers, one per line:

```text
INSTALLER:UP:PASS
INSTALLER:STEP:<screen>                  LIST, CHOOSE, REVIEW, PERMISSIONS, INSTALLING, DONE, CONFIRM_REMOVE
INSTALLER:LIST:PASS count=<n>            INSTALLER:LIST:FAIL <reason>
INSTALLER:PICK:PASS <path>               INSTALLER:PICK:FAIL <reason>
INSTALLER:INSPECT:PASS <system_name>     INSTALLER:INSPECT:FAIL <reason>
INSTALLER:CONSENT:SHOWN perms=<n> problems=<n>
INSTALLER:INSTALL:PASS <system_name>     INSTALLER:INSTALL:FAIL <reason>
INSTALLER:REMOVE:PASS <system_name>      INSTALLER:REMOVE:FAIL <reason>
INSTALLER:REMOVE:REFUSED <system_name>   (a core app; nothing is sent to pkgd)
INSTALLER:DEVELOP:PASS <label> asked=<0|1>   INSTALLER:DEVELOP:DENIED
INSTALLER:DEVELOP:ASK perms=<n>          INSTALLER:DEVELOP:FAIL <reason>
```

The Installer has two verbs for `application/x-lazyos-package`: `open` and
`install` start the wizard above at Review, and `develop` (started with
`--develop <path>`) shows only the development consent described in
"Development runs" (section 7).

`tools/screenshot/examples/xui_installer.json` (a desktop image) waits for
core provisioning, copies the sample to `/transient`, opens it with
`pkgctl open`, walks Review, Permissions and Install, shows the list (the
user package first, the core apps marked "Built-in"), removes the package,
then opens the Choose step and its picker (in `$HOME`).
