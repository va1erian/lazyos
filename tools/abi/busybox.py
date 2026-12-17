#!/usr/bin/env python3
"""Fetch and build the pinned static-musl BusyBox the image ships as its shell.

BusyBox is the system shell (issue #254), so it is a *build artifact*, never a
committed blob. `ensure_busybox()` returns a path to a static musl binary
for the target table's CPU, preferring, in order:

1. `tools/abi/busybox` — a binary dropped by hand (or by CI) for an offline run;
2. `target/abi/busybox/busybox` — a cached build from a previous run (in a git
   worktree, the main checkout's cached build is copied here first);
3. a fresh build from the pinned source tarball, when the host is Linux with
   `musl-gcc` (and the Debian/Ubuntu `linux-libc-dev` headers) available;
4. the same build inside an Alpine container (Alpine's `gcc` is natively musl),
   when Docker is running — this is what makes a Windows or macOS host work.

The build is `defconfig` + `CONFIG_STATIC=y`, with the `tc` applet disabled (its
kernel headers conflict on modern distros) and the shell's interactive line
editing set explicitly (`LINE_EDITING`: Tab completion of commands, files and
`~user`, history kept in `~/.ash_history`, Ctrl-R search), so it does not depend
on what `defconfig` happens to enable. If any step is unavailable the
function returns `None` and the bench marks BusyBox `unavailable`; it never
raises, so a Windows or minimal host still builds the OS, which then boots
without a console shell (`build.rs` logs a warning).
"""

from __future__ import annotations

import hashlib
import os
import shutil
import subprocess
import sys
import tarfile
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
sys.path.append(str(ROOT / "tools"))
import lazyos_target  # noqa: E402  (tools/lazyos_target.py: the target table)

TARGET = lazyos_target.current()
VERSION = "1.36.1"
URL = f"https://busybox.net/downloads/busybox-{VERSION}.tar.bz2"
# Pinned digest of the release tarball: the build runs `make` on this source,
# so the bytes must match the release, not merely come over HTTPS.
SHA256 = "b8cc24c9574d809e7279c3be349795c5d5ceb6fdf19ca709f80cde50e47de314"
BUILD_ROOT = ROOT / "target" / "abi" / "busybox"
SOURCE = BUILD_ROOT / f"busybox-{VERSION}"
OUTPUT = BUILD_ROOT / "busybox"
MANUAL = ROOT / "tools" / "abi" / "busybox"
# Container image for the Docker build. Alpine is musl-native, so a plain `gcc`
# produces a static musl binary without `musl-gcc` or the Debian header dance.
DOCKER_IMAGE = "alpine:3.20"
# The image runs x86-64 guests, so an ARM host (Apple Silicon, Windows on Arm)
# must not silently get the native ARM variant of the container.
DOCKER_PLATFORM = "linux/amd64"
# Upper bound for pull + `apk add` + compile; a stalled pull or a wedged build
# must not block image provisioning forever.
DOCKER_TIMEOUT_SECONDS = 1800

# The host's kernel headers are not on musl's include path. These two Debian
# locations supply `linux/*.h` and the `asm/*.h` it includes; a host without
# them simply fails the build and reports BusyBox unavailable.
# The guest CPU may lack AVX (QEMU's default TCG model has none), so the
# shell is built for the target table's baseline (`c_flags`) whatever the host
# compiler defaults to (Ubuntu 26.04 ships x86-64-v3 builds).
EXTRA_CFLAGS = " ".join(
    [*TARGET.c_flags, "-idirafter", "/usr/include", "-idirafter", f"/usr/include/{TARGET.name}-linux-gnu"]
)


# What the interactive `sh` (ash) needs for a comfortable prompt. Set after
# `defconfig`, then `oldconfig` settles dependencies. `FEATURE_EDITING_ASK_TERMINAL`
# is left alone: it queries the terminal's size with an escape sequence.
LINE_EDITING = {
    "FEATURE_EDITING": "y",
    "FEATURE_EDITING_MAX_LEN": "1024",
    "FEATURE_EDITING_HISTORY": "256",
    "FEATURE_EDITING_SAVEHISTORY": "y",
    "FEATURE_EDITING_SAVE_ON_EXIT": "y",
    "FEATURE_REVERSE_SEARCH": "y",
    "FEATURE_TAB_COMPLETION": "y",
    "FEATURE_USERNAME_COMPLETION": "y",
    "FEATURE_EDITING_FANCY_PROMPT": "y",
    "FEATURE_EDITING_WINCH": "y",
    "ASH_INTERACTIVE": "y",
    "ASH_EXPAND_PRMT": "y",
}
# Written beside the cached binary: a build made with another configuration is
# stale and is rebuilt (`ensure_busybox`).
CONFIG_STAMP = BUILD_ROOT / "config.stamp"


def config_stamp() -> str:
    """A fingerprint of every option this script sets on top of `defconfig`."""
    wanted = sorted(LINE_EDITING.items()) + [("STATIC", "y"), ("TC", "n")]
    return hashlib.sha256(repr(wanted).encode()).hexdigest()[:16]


def apply_line_editing(lines: list[str]) -> list[str]:
    """`.config` lines with `LINE_EDITING` set: an existing `CONFIG_X=..` or
    `# CONFIG_X is not set` line is replaced, a missing one appended."""
    def sets_one(line: str) -> bool:
        return any(
            line.startswith(f"CONFIG_{key}=") or line == f"# CONFIG_{key} is not set"
            for key in LINE_EDITING
        )

    kept = [line for line in lines if not sets_one(line)]
    return kept + [f"CONFIG_{key}={value}" for key, value in LINE_EDITING.items()]


HINT = """busybox: no static BusyBox is available, so the image will have no /busybox
and the desktop Terminal / console shell report TERM:SPAWN:FAIL. To fix it, either
  * start Docker and re-run `python tools/abi/busybox.py` (builds the pinned release
    tarball from busybox.net, verified by SHA-256, inside an Alpine container), or
  * build it on Linux (or WSL) with musl-gcc + linux-libc-dev: python tools/abi/busybox.py, or
  * copy any static musl busybox for the guest's CPU to tools/abi/busybox, or
    point LAZYOS_BUSYBOX at it, then re-run `cargo build`."""


def _main_checkout_build() -> Path | None:
    """The main checkout's cached build when this tree is a git worktree, so a
    fresh worktree reuses it instead of needing musl-gcc or Docker again."""
    try:
        common = subprocess.run(
            ["git", "rev-parse", "--path-format=absolute", "--git-common-dir"],
            cwd=ROOT, capture_output=True, text=True, check=False,
        ).stdout.strip()
    except OSError:
        return None
    if not common:
        return None
    main_root = Path(common).parent
    if main_root.resolve() == ROOT.resolve():
        return None
    candidate = main_root / OUTPUT.relative_to(ROOT)
    return candidate if candidate.is_file() else None


def _stamp_matches(binary: Path) -> bool:
    stamp = binary.with_name(CONFIG_STAMP.name)
    try:
        return stamp.read_text(encoding="utf-8").strip() == config_stamp()
    except OSError:
        return False


def _cached() -> Path | None:
    """A binary to use now. A hand-dropped one is trusted as is; a cached build
    only when it was made with the current configuration (`_stale` finds the
    others)."""
    if MANUAL.is_file():
        return MANUAL
    if OUTPUT.is_file() and _stamp_matches(OUTPUT):
        return OUTPUT
    shared = _main_checkout_build()
    if shared is not None and _stamp_matches(shared):
        # Copied, not referenced: `build.rs` only searches this tree.
        OUTPUT.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(shared, OUTPUT)
        shutil.copyfile(shared.with_name(CONFIG_STAMP.name), CONFIG_STAMP)
        print(f"busybox: reused {shared}", file=sys.stderr)
        return OUTPUT
    return None


def _stale() -> Path | None:
    """A cached build made with an older configuration: used only when it
    cannot be rebuilt, so a host without a toolchain keeps its shell."""
    return OUTPUT if OUTPUT.is_file() else None


def _sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for block in iter(lambda: handle.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def _download(archive: Path) -> bool:
    """Fetch the tarball to a temporary name and move it into place only once
    it is complete and matches the pinned digest, so an interrupted or tampered
    download can never be mistaken for a cached archive."""
    partial = archive.with_suffix(archive.suffix + ".part")
    print(f"busybox: downloading {URL}", file=sys.stderr)
    try:
        urllib.request.urlretrieve(URL, partial)
        if _sha256(partial) != SHA256:
            raise ValueError("SHA-256 does not match the pinned release digest")
        partial.replace(archive)
    except Exception as error:  # noqa: BLE001 - any failure is "unavailable"
        partial.unlink(missing_ok=True)
        print(f"busybox: download failed: {error}", file=sys.stderr)
        return False
    return True


# Written into a source tree only after a full extraction, then the tree is
# moved into place; a tree without it is partial and is never trusted.
EXTRACTED_MARK = ".lazyos-extracted"


def _fetch() -> bool:
    if (SOURCE / EXTRACTED_MARK).is_file():
        return True
    # Anything else at SOURCE is a half-extracted tree (a CI run cancelled
    # mid-extract that cached its `target/`; the `Makefile` is among the first
    # files extracted, so its presence proves nothing): rebuild it rather than
    # let `make defconfig` fail on it forever.
    shutil.rmtree(SOURCE, ignore_errors=True)
    BUILD_ROOT.mkdir(parents=True, exist_ok=True)
    archive = BUILD_ROOT / f"busybox-{VERSION}.tar.bz2"
    # A cached archive is re-verified too: it may predate the pin or be corrupt.
    if archive.is_file() and _sha256(archive) != SHA256:
        print("busybox: cached archive fails the digest check; discarding", file=sys.stderr)
        archive.unlink()
    if not archive.is_file() and not _download(archive):
        return False
    # Extract beside the final location and publish with one rename, so SOURCE
    # either does not exist or is complete.
    staging = BUILD_ROOT / f".extract-{os.getpid()}"
    try:
        shutil.rmtree(staging, ignore_errors=True)
        staging.mkdir()
        with tarfile.open(archive, "r:bz2") as tar:
            _safe_extract(tar, staging)
        extracted = staging / SOURCE.name
        if not (extracted / "Makefile").is_file():
            raise ValueError("the archive has no top-level Makefile")
        (extracted / EXTRACTED_MARK).write_text("ok\n", encoding="utf-8")
        extracted.rename(SOURCE)
    except Exception as error:  # noqa: BLE001 - a bad archive is "unavailable"
        print(f"busybox: extract failed: {error}", file=sys.stderr)
        # Never leave a half-extracted tree or a bad archive to poison a retry.
        shutil.rmtree(SOURCE, ignore_errors=True)
        archive.unlink(missing_ok=True)
        return False
    finally:
        shutil.rmtree(staging, ignore_errors=True)
    return SOURCE.is_dir()


def _safe_extract(tar: tarfile.TarFile, dest: Path) -> None:
    """Extract a remote tarball without path traversal or link tricks.

    Members must stay inside `dest`, and link members are refused outright on
    Pythons whose `tarfile` has no extraction filter (a later member could
    otherwise write through an earlier link). Where the `data` filter exists
    (3.12+, backported to security releases) it is applied as well.
    """
    root = dest.resolve()
    has_filter = hasattr(tarfile, "data_filter")
    for member in tar.getmembers():
        target = (root / member.name).resolve()
        if root not in target.parents and target != root:
            raise ValueError(f"refusing path outside the build dir: {member.name}")
        if not has_filter and (member.issym() or member.islnk()):
            raise ValueError(f"refusing link member without a tar filter: {member.name}")
    if has_filter:
        tar.extractall(dest, filter="data")
    else:
        tar.extractall(dest)


def _configure() -> bool:
    subprocess.run(["make", "defconfig"], cwd=SOURCE, capture_output=True, text=True, check=True)
    config = SOURCE / ".config"
    lines = config.read_text(encoding="utf-8").splitlines()
    patched = []
    for line in lines:
        if line == "# CONFIG_STATIC is not set":
            patched.append("CONFIG_STATIC=y")
        elif line == "CONFIG_TC=y":
            # The `tc` applet needs `struct tc_cbq_*`, dropped from modern
            # kernel headers; it is irrelevant to a shell image.
            patched.append("# CONFIG_TC is not set")
        else:
            patched.append(line)
    config.write_text("\n".join(apply_line_editing(patched)) + "\n", encoding="utf-8")
    # Settle dependencies without prompting (a symbol whose dependency is off
    # would otherwise stop the build asking about it).
    subprocess.run(
        ["make", "oldconfig"], cwd=SOURCE, input="\n" * 500, text=True,
        capture_output=True, check=True,
    )
    return True


def _compile() -> bool:
    jobs = str(max(1, (os.cpu_count() or 1)))
    cmd = [
        "make",
        f"-j{jobs}",
        "CC=musl-gcc",
        "HOSTCC=gcc",
        f"EXTRA_CFLAGS={EXTRA_CFLAGS}",
    ]
    result = subprocess.run(cmd, cwd=SOURCE, capture_output=True, text=True)
    if result.returncode != 0:
        print("busybox: build failed", file=sys.stderr)
        print(result.stderr[-2000:], file=sys.stderr)
        return False
    return (SOURCE / "busybox").is_file()


def _docker_ready() -> bool:
    """Whether a Docker engine is installed *and* answering (Docker Desktop can
    be installed with its engine stopped)."""
    if shutil.which("docker") is None:
        return False
    try:
        return subprocess.run(
            ["docker", "info"], capture_output=True, timeout=30
        ).returncode == 0
    except (OSError, subprocess.TimeoutExpired):
        return False


# Run inside the container: same recipe as `_configure`/`_compile`, with the
# patches applied by `sed` because the host may have no `make` at all.
_DOCKER_SCRIPT = (
    "set -e; "
    "apk add --no-cache build-base linux-headers perl >/dev/null; "
    "make defconfig >/dev/null; "
    "sed -i -e 's/^# CONFIG_STATIC is not set$/CONFIG_STATIC=y/' "
    "-e 's/^CONFIG_TC=y$/# CONFIG_TC is not set/' .config; "
    + "".join(
        f"sed -i -e '/^CONFIG_{key}=/d' -e '/^# CONFIG_{key} is not set$/d' .config; "
        f"echo CONFIG_{key}={value} >> .config; "
        for key, value in LINE_EDITING.items()
    )
    + "yes '' | make oldconfig >/dev/null; "
    "make -j\"$(nproc)\" CC=gcc HOSTCC=gcc >/dev/null"
)


def _is_x86_64_elf(path: Path) -> bool:
    """Whether `path` is an ELF64 executable for x86-64 (`e_machine` 0x3e)."""
    with path.open("rb") as handle:
        header = handle.read(20)
    return len(header) == 20 and header[:5] == b"\x7fELF\x02" and header[18:20] == b"\x3e\x00"


def _docker_compile() -> bool:
    """Build the fetched source tree in an Alpine container (bind-mounted, so
    the binary lands in `SOURCE` on the host)."""
    name = f"lazyos-busybox-{os.getpid()}"
    cmd = [
        "docker", "run", "--rm", "--name", name,
        f"--platform={DOCKER_PLATFORM}",
        "-v", f"{SOURCE}:/src",
        "-w", "/src",
        DOCKER_IMAGE, "sh", "-c", _DOCKER_SCRIPT,
    ]
    print(f"busybox: building in a {DOCKER_IMAGE} ({DOCKER_PLATFORM}) container", file=sys.stderr)
    try:
        result = subprocess.run(
            cmd, capture_output=True, text=True, timeout=DOCKER_TIMEOUT_SECONDS
        )
    except subprocess.TimeoutExpired:
        # `run` kills the client, not the container: remove it so a retry can
        # reuse the name and no build keeps running in the background.
        subprocess.run(["docker", "rm", "-f", name], capture_output=True)
        print(f"busybox: docker build timed out after {DOCKER_TIMEOUT_SECONDS}s", file=sys.stderr)
        return False
    if result.returncode != 0:
        print("busybox: docker build failed", file=sys.stderr)
        print(result.stderr[-2000:], file=sys.stderr)
        return False
    built = SOURCE / "busybox"
    if not built.is_file():
        return False
    if not _is_x86_64_elf(built):
        # Never cache a wrong-architecture binary for an x86-64 image.
        print("busybox: docker produced a non-x86-64 binary; discarding", file=sys.stderr)
        built.unlink()
        return False
    return True


def _build_native() -> bool:
    return _fetch() and _configure() and _compile()


def _build_docker() -> bool:
    return _fetch() and _docker_compile()


def _use_stale() -> Path | None:
    old = _stale()
    if old is not None:
        print(f"busybox: could not rebuild; keeping {old} (no Tab completion)", file=sys.stderr)
    return old


def ensure_busybox() -> Path | None:
    """Return a path to a static BusyBox, building it if the host allows."""
    cached = _cached()
    if cached is not None:
        return cached
    native = sys.platform == "linux" and shutil.which("musl-gcc") is not None
    if native:
        build = _build_native
    elif _docker_ready():
        build = _build_docker
    else:
        print("busybox: no musl-gcc and no running Docker engine", file=sys.stderr)
        return _use_stale()
    try:
        if not build():
            return _use_stale()
    except Exception as error:  # noqa: BLE001 - any tool failure is "unavailable"
        print(f"busybox: build unavailable: {error}", file=sys.stderr)
        # `capture_output` hides why make failed; the tail is the diagnosis.
        detail = (getattr(error, "stderr", "") or "").strip()
        if detail:
            print(f"busybox: tool stderr (tail):\n{detail[-2000:]}", file=sys.stderr)
        return _use_stale()
    OUTPUT.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(SOURCE / "busybox", OUTPUT)
    CONFIG_STAMP.write_text(config_stamp() + "\n", encoding="utf-8")
    print(f"busybox: built {OUTPUT}", file=sys.stderr)
    return OUTPUT


if __name__ == "__main__":
    path = ensure_busybox()
    if path is None:
        print("unavailable")
        print(HINT, file=sys.stderr)
        raise SystemExit(1)
    print(path)
