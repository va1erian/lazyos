"""The `manifest.toml` rules of a LazyOS package, as the Rust reader has them.

`libs/lazypkg` (`validate.rs`, `grammar.rs`, `files.rs`, `version.rs`) is the
reference; this module checks the same rules on the host so a mistake is caught
before an archive is written. Both run the shared cases in
`libs/lazypkg/tests/cases/manifest.toml`, so the two cannot drift apart
silently. See `docs/packages.md`, section 3.
"""

from __future__ import annotations

import functools
import re

MAX_SYSTEM_NAME = 128
MAX_ARCH = 16
MAX_NAME = 64
MAX_AUTHOR = 128
MAX_DESCRIPTION = 1024
MAX_ARGS = 16
MAX_ARG = 256
MAX_VERB = 16
# `lazypkg::MAX_PROCESSES`, `MAX_PROCESS_NAME` and `MAX_PROGRAM`: the
# `[processes.<name>]` child labels (issue #832).
MAX_PROCESSES = 4
MAX_PROCESS_NAME = 24
MAX_PROGRAM = 255

# `[app] kind`: `application` (the default) or `developer-tool`.
KINDS = ("application", "developer-tool")
#: The kind whose permissions are default-allow (`lazypkg`'s `devtool::KIND`,
#: docs/devtool-packages-plan.md section 2).
DEVELOPER_TOOL = "developer-tool"
# `lazypkg::Category::ALL`, in menu order; the first is the default.
CATEGORIES = ("accessories", "development", "games", "graphics", "internet", "office", "system", "utilities")
DEFAULT_CATEGORY = CATEGORIES[0]

# `lazypkg::HOME_VAR`: a files rule may start with it, and only there.
HOME_VAR = "$HOME"
# F5 cleanup switch, mirroring `files::REJECT_ABSOLUTE_HOME` in libs/lazypkg:
# an absolute path inside a home directory is refused with a pointer to
# `$HOME` (on since issue #509). The two switches move together.
REJECT_ABSOLUTE_HOME = True
# `fhs::state::HOME_ROOT` (`fhs::mount::HOME`), and the legacy data volume's
# home (`fhs::mount::DATA` + `/home`) that F4 retired.
HOME_ROOTS = ("/home", "/data/home")

_SYSTEM_LABEL = re.compile(r"[a-z0-9](?:[a-z0-9-]*[a-z0-9])?")
_MIME = re.compile(r"[a-z0-9.+-]+/[a-z0-9.+-]+")
_VERB = re.compile(r"[a-z]+")
_INTERFACE = re.compile(r"[a-z0-9]+(?:\.[a-z0-9]+)*\.v[0-9]+")
_FILE_SEGMENT = re.compile(r"[A-Za-z0-9_.-]+")
_TOPIC_SEGMENT = re.compile(r"[a-z0-9_.-]+")
_PROCESS_NAME = re.compile(r"[a-z0-9][a-z0-9_-]*")
_PROGRAM_SEGMENT = re.compile(r"[A-Za-z0-9_.-]+")

# --- Versions (`lazypkg::Version`) -------------------------------------------

MAX_VERSION_LEN = 64
_NUMBER = re.compile(r"0|[1-9][0-9]*")
_IDENT = re.compile(r"[0-9A-Za-z-]+")
_DIGITS = re.compile(r"[0-9]+")

# The `Display` of each `lazypkg::VersionError`, word for word.
VERSION_LENGTH = "is empty or longer than 64 bytes"
VERSION_COMPONENTS = "must have two to four numbers"
VERSION_NUMBER = "has a number that is not decimal below 65536 without a leading zero"
VERSION_PRERELEASE = "has a pre-release part that is not dot-separated [0-9A-Za-z-] identifiers"


class VersionError(ValueError):
    """`text` is not a version; the message is the reason."""


def _identifier_key(ident):
    # Semver 11.4: numeric identifiers numerically, before alphanumeric ones.
    return (0, int(ident), "") if _DIGITS.fullmatch(ident) else (1, 0, ident)


@functools.total_ordering
class Version:
    """A package version, ordered like `lazypkg::Version` (1.0 == 1.0.0)."""

    def __init__(self, text):
        if not isinstance(text, str) or not (0 < len(text.encode("utf-8")) <= MAX_VERSION_LEN):
            raise VersionError(VERSION_LENGTH)
        core_text, dash, pre = text.partition("-")
        parts = core_text.split(".")
        if not 2 <= len(parts) <= 4:
            raise VersionError(VERSION_COMPONENTS)
        if not all(_NUMBER.fullmatch(part) and int(part) < 65536 for part in parts):
            raise VersionError(VERSION_NUMBER)
        idents = pre.split(".") if dash else []
        for ident in idents:
            if not _IDENT.fullmatch(ident) or (_DIGITS.fullmatch(ident) and not _NUMBER.fullmatch(ident)):
                raise VersionError(VERSION_PRERELEASE)
        self.text = text
        self.core = tuple(int(part) for part in parts) + (0,) * (4 - len(parts))
        self.prerelease = pre if dash else None
        # A release sorts after every pre-release of the same core.
        # Tuples compare like semver identifier lists: a shorter prefix is lower.
        pre_key = (0, tuple(_identifier_key(ident) for ident in idents)) if dash else (1, ())
        self._key = (self.core, pre_key)

    def __eq__(self, other):
        return isinstance(other, Version) and self._key == other._key

    def __lt__(self, other):
        return self._key < other._key

    def __hash__(self):
        return hash(self._key)

    def __str__(self):
        return self.text

    def __repr__(self):
        return f"Version({self.text!r})"


def version_problem(text):
    """Why `text` is not a version, or None."""
    try:
        Version(text)
    except VersionError as error:
        return str(error)
    return None


# --- Field grammars (`grammar.rs`, `files.rs`) --------------------------------


def _valid_system_name(name):
    if not isinstance(name, str) or not (0 < len(name.encode("utf-8")) <= MAX_SYSTEM_NAME):
        return False
    labels = name.split(".")
    return len(labels) >= 3 and all(_SYSTEM_LABEL.fullmatch(label) for label in labels)


def _valid_topic(topic):
    if not isinstance(topic, str):
        return False
    if topic.startswith("publish:"):
        rest = topic[len("publish:"):]
    elif topic.startswith("subscribe:"):
        rest = topic[len("subscribe:"):]
    else:
        return False
    if not rest:
        return False
    segments = rest.split("/")
    for index, segment in enumerate(segments):
        if segment == "#":
            if index != len(segments) - 1:
                return False
        elif segment == "+":
            continue
        elif not _TOPIC_SEGMENT.fullmatch(segment) or not segment.strip("."):
            # A dot-only segment (`.`, `..`) is refused, as the kernel refuses it.
            return False
    return True


def is_absolute_home(path):
    """Whether `path` is a home root or inside one (`files::is_absolute_home`)."""
    return any(path == root or path.startswith(root + "/") for root in HOME_ROOTS)


def file_rule_problem(rule, field="permissions.files"):
    """Why the files rule `rule` is refused, or None (`files::check_rule`).

    `field` names the manifest field the entry is in, for the message."""
    shape = f"{field} entry {rule!r} is not a read:/write: absolute or $HOME/ path"
    if not isinstance(rule, str):
        return shape
    for verb in ("read:", "write:"):
        if rule.startswith(verb):
            path = rule[len(verb):]
            break
    else:
        return shape
    relative = path.startswith(HOME_VAR)
    rest = path[len(HOME_VAR):] if relative else path
    if not rest.startswith("/"):
        return shape
    rest = rest[1:]
    if HOME_VAR in rest:
        return f"{field} entry {rule!r} may use $HOME only as its first segment"
    for segment in rest.split("/"):
        if not segment or segment == "..":
            return shape
        if segment != "*" and not _FILE_SEGMENT.fullmatch(segment):
            return shape
    if REJECT_ABSOLUTE_HOME and not relative and is_absolute_home(path):
        return f"{field} entry {rule!r} names a home directory; write it as $HOME/..."
    return None


def _verb_and_path(rule):
    for verb in ("read", "write"):
        if rule.startswith(verb + ":"):
            return verb, rule[len(verb) + 1:]
    return None


def file_rule_covers(app_rule, child_rule):
    """Whether the app's rule covers the child process's (`files::covers`).

    The verb must be the same, and the app's path must be the child's or a
    directory above it; an app `*` matches any one child segment."""
    app, child = _verb_and_path(app_rule), _verb_and_path(child_rule)
    if app is None or child is None or app[0] != child[0]:
        return False
    wanted, got = app[1].split("/"), child[1].split("/")
    if len(got) < len(wanted):
        return False
    return all(w == g or w == "*" for w, g in zip(wanted, got))


# --- The manifest (`validate.rs`) ---------------------------------------------


def _check_keys(table, allowed, where, problems):
    if not isinstance(table, dict):
        problems.append(f"{where} must be a table")
        return
    for key in table:
        if key not in allowed:
            problems.append(f"{where} has unknown field {key!r}")


def _list_field(table, key, where, problems):
    """`table[key]` when it is a list, else record a problem and yield nothing."""
    value = table.get(key, [])
    if isinstance(value, list):
        return value
    problems.append(f"{where}.{key} must be an array")
    return []


def _valid_arch(name):
    """`libs/lazypkg/src/arch.rs` `valid_name`: 1..=16 of `[a-z0-9_]`, a letter first."""
    return (isinstance(name, str) and 1 <= len(name) <= MAX_ARCH and name[0].isascii()
            and name[0].islower() and all(c.isascii() and (c.islower() or c.isdigit() or c == "_")
                                          for c in name))


def _check_app(app, problems):
    name = app.get("name")
    if not isinstance(name, str) or not (1 <= len(name) <= MAX_NAME):
        problems.append(f"app.name must be 1..{MAX_NAME} characters")
    elif any(ord(char) < 0x20 or 0x7F <= ord(char) <= 0x9F for char in name):
        problems.append("app.name must not contain control characters")
    if not _valid_system_name(app.get("system_name")):
        problems.append(f"app.system_name {app.get('system_name')!r} is not a reverse-DNS name")
    author = app.get("author")
    if not isinstance(author, str) or not (1 <= len(author) <= MAX_AUTHOR):
        problems.append(f"app.author must be 1..{MAX_AUTHOR} characters")
    reason = version_problem(app.get("version"))
    if reason is not None:
        problems.append(f"app.version {app.get('version')!r} {reason}")
    arch = app.get("arch")
    if arch is not None and not _valid_arch(arch):
        problems.append(f"app.arch {arch!r} is not a CPU name (the target table's, such as \"x86_64\")")
    description = app.get("description")
    if description is not None and (not isinstance(description, str) or len(description) > MAX_DESCRIPTION):
        problems.append(f"app.description must be at most {MAX_DESCRIPTION} characters")
    category = app.get("category")
    if category is not None and category not in CATEGORIES:
        problems.append(f"app.category {category!r} must be one of {', '.join(CATEGORIES)}")
    kind = app.get("kind")
    if kind is not None and kind not in KINDS:
        problems.append(f"app.kind {kind!r} must be one of {', '.join(KINDS)}")
    shell = app.get("shell")
    if shell is not None and not isinstance(shell, bool):
        problems.append("app.shell must be true or false")
    elif shell is not None and kind != DEVELOPER_TOOL:
        problems.append(f"app.shell is only for a package with kind = {DEVELOPER_TOOL!r}")


def _check_entry(entry, arch, problems):
    binary = entry.get("binary")
    abi = entry.get("abi")
    # A LazyVM app is a jar the shared lazyvm-ui runs; anything else is a program
    # for the package's CPU, a module on wasm32 (`lazypkg::arch::program_suffix`).
    program = ".wasm" if arch == "wasm32" else ".elf"
    suffix, what = (".jar", 'a .jar file (abi "lazyvm")') if abi == "lazyvm" else (program, f"a {program} file")
    if not isinstance(binary, str) or not binary.endswith(suffix):
        problems.append(f"entry.binary {binary!r} must name {what}")
    if abi is not None and abi not in ("native", "linux", "lazyvm"):
        problems.append(f'entry.abi {abi!r} must be "native", "linux" or "lazyvm"')
    autostart = entry.get("autostart", False)
    if not isinstance(autostart, bool):
        problems.append(f"entry.autostart {autostart!r} must be true or false")
    resident = entry.get("resident", False)
    if not isinstance(resident, bool):
        problems.append(f"entry.resident {resident!r} must be true or false")
    args = entry.get("args", [])
    if not isinstance(args, list) or len(args) > MAX_ARGS:
        problems.append(f"entry.args may hold at most {MAX_ARGS} items")
    else:
        for arg in args:
            if not isinstance(arg, str) or len(arg.encode("utf-8")) > MAX_ARG:
                problems.append(f"entry.args items must be at most {MAX_ARG} bytes")


def _check_mime(mime, problems):
    if not isinstance(mime, list):
        problems.append("mime must be an array of tables")
        return
    for index, handler in enumerate(mime):
        _check_keys(handler, {"type", "verbs", "icon"}, f"mime[{index}]", problems)
        if not isinstance(handler, dict):
            continue
        mime_type = handler.get("type")
        if not isinstance(mime_type, str) or not _MIME.fullmatch(mime_type):
            problems.append(f"mime[{index}].type must be type/subtype")
        verbs = handler.get("verbs")
        if not isinstance(verbs, list) or not verbs:
            problems.append(f"mime[{index}].verbs must not be empty")
        else:
            for verb in verbs:
                if not isinstance(verb, str) or not (1 <= len(verb) <= MAX_VERB) or not _VERB.fullmatch(verb):
                    problems.append(f"mime[{index}] verb {verb!r} must be 1..{MAX_VERB} lowercase letters")
        icon = handler.get("icon")
        if icon is not None and (not isinstance(icon, str) or not icon.startswith("icons/") or ".." in icon):
            problems.append(f"mime[{index}].icon must be an icons/ prefix")


def _check_permissions(permissions, problems):
    _check_keys(permissions, {"interfaces", "topics", "files", "network", "develop"}, "permissions", problems)
    if not isinstance(permissions, dict):
        return
    develop = permissions.get("develop", False)
    if not isinstance(develop, bool):
        problems.append(f"permissions.develop {develop!r} must be true or false")
    for interface in _list_field(permissions, "interfaces", "permissions", problems):
        if not isinstance(interface, str) or not _INTERFACE.fullmatch(interface):
            problems.append(f"permissions.interfaces entry {interface!r} is not name.vN")
    for topic in _list_field(permissions, "topics", "permissions", problems):
        if not _valid_topic(topic):
            problems.append(f"permissions.topics entry {topic!r} is not a publish:/subscribe: pattern")
    for rule in _list_field(permissions, "files", "permissions", problems):
        problem = file_rule_problem(rule)
        if problem is not None:
            problems.append(problem)
    if permissions.get("network", []) not in ([], ["outbound"]):
        problems.append('permissions.network must be empty or exactly ["outbound"]')


def _valid_program_path(path):
    """`lazypkg`'s `valid_program_path`: absolute, canonical, bounded."""
    if not isinstance(path, str) or not path.startswith("/") or len(path.encode("utf-8")) > MAX_PROGRAM:
        return False
    return all(
        _PROGRAM_SEGMENT.fullmatch(segment) and segment.strip(".")
        for segment in path[1:].split("/")
    )


def _check_processes(processes, permissions, problems):
    """The `[processes.<name>]` tables: each at most what the app holds
    (`processes.rs`, issue #832)."""
    if not isinstance(processes, dict):
        problems.append("processes must be a table")
        return
    if len(processes) > MAX_PROCESSES:
        problems.append(f"processes may hold at most {MAX_PROCESSES} tables")
    if not isinstance(permissions, dict):
        permissions = {}
    held_interfaces = permissions.get("interfaces", [])
    held_files = permissions.get("files", [])
    held_outbound = "outbound" in permissions.get("network", [])
    programs = set()
    for name in sorted(processes):
        table = processes[name]
        if len(name) > MAX_PROCESS_NAME or not _PROCESS_NAME.fullmatch(name):
            problems.append(
                f"processes name {name!r} must be 1..={MAX_PROCESS_NAME} characters of [a-z0-9_-], "
                "starting with a letter or digit"
            )
            continue
        where = f"processes.{name}"
        if not isinstance(table, dict):
            problems.append(f"{where} must be a table")
            continue
        _check_keys(table, {"program", "interfaces", "files", "network"}, where, problems)
        program = table.get("program")
        if not _valid_program_path(program):
            problems.append(
                f"{where}.program {program!r} must be an absolute path of /-separated "
                "segments of [A-Za-z0-9_.-]"
            )
        elif program in programs:
            problems.append(f"{where}.program {program!r} is also the program of another process")
        else:
            programs.add(program)
        for interface in _list_field(table, "interfaces", where, problems):
            if not isinstance(interface, str) or not _INTERFACE.fullmatch(interface):
                problems.append(f"{where}.interfaces entry {interface!r} is not name.vN")
            elif interface not in held_interfaces:
                problems.append(
                    f"{where}.interfaces entry {interface!r} is not in the app's permissions.interfaces"
                )
        network = table.get("network", [])
        if network not in ([], ["outbound"]):
            problems.append(f'{where}.network must be empty or exactly ["outbound"]')
        elif network and not held_outbound:
            problems.append(
                f"{where}.network asks for outbound, which the app's permissions.network does not hold"
            )
        for rule in _list_field(table, "files", where, problems):
            problem = file_rule_problem(rule, f"{where}.files")
            if problem is not None:
                problems.append(problem)
            elif not any(isinstance(held, str) and file_rule_covers(held, rule) for held in held_files):
                problems.append(
                    f"{where}.files entry {rule!r} is not covered by a permissions.files rule of the app "
                    "(the same read:/write: and the same path or a directory above it)"
                )


def _check_developer_tool(manifest, problems):
    """What a `developer-tool` may not declare (`lazypkg`'s `tool.rs`): it is default-allow minus a
    reviewed deny list, so `interfaces` and `topics` would only look like a limit."""
    allowed = (None, "development", "system") if manifest["app"].get("shell") is True else (None, "development")
    if manifest["app"].get("category") not in allowed:
        problems.append('app.category of a developer-tool must be "development" or absent'
                        + (" (or \"system\" for a shell)" if "system" in allowed else ""))
    permissions = manifest.get("permissions", {})
    if isinstance(permissions, dict):
        for field in ("interfaces", "topics"):
            if permissions.get(field):
                problems.append(
                    f"permissions.{field} must be empty or absent for a developer-tool: it can call "
                    "anything but the reviewed deny list, so a list would only look like a limit")
    if manifest.get("processes"):
        problems.append("a developer-tool cannot declare [processes.<name>] tables: the programs it "
                        "starts keep its own label")


def validate_manifest(manifest):
    """Return every problem in a parsed manifest (empty means valid)."""
    problems = []
    _check_keys(manifest, {"app", "entry", "mime", "permissions", "processes"}, "manifest", problems)
    app = manifest.get("app")
    _check_keys(app, {"name", "system_name", "author", "version", "arch", "description", "category", "kind",
                           "shell"}, "app", problems)
    if not isinstance(app, dict):
        return problems + ["app must be a table"]
    _check_app(app, problems)
    if app.get("kind") == DEVELOPER_TOOL:
        _check_developer_tool(manifest, problems)
    entry = manifest.get("entry")
    _check_keys(entry, {"binary", "args", "abi", "autostart", "resident"}, "entry", problems)
    if not isinstance(entry, dict):
        return problems + ["entry must be a table"]
    _check_entry(entry, app.get("arch"), problems)
    _check_mime(manifest.get("mime", []), problems)
    _check_permissions(manifest.get("permissions", {}), problems)
    _check_processes(manifest.get("processes", {}), manifest.get("permissions", {}), problems)
    return problems
