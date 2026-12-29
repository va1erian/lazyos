#!/usr/bin/env python3
"""Build the Linux-ABI conformance fixtures.

Fixtures are ordinary Rust programs built for the target table's Linux triple
(static). They are *not* part of the OS build. If the musl target/toolchain is
unavailable the script reports what it could build and exits 0 — the bench then
marks those fixtures "unavailable" rather than failing CI on tooling.

Output: target/abi/fixtures/<name>.elf and a JSON map on stdout.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

import busybox

ROOT = Path(__file__).resolve().parent.parent.parent
FIXTURES = ROOT / "tools" / "abi" / "fixtures"
sys.path.append(str(Path(__file__).resolve().parents[1]))
import lazyos_target  # noqa: E402  (tools/lazyos_target.py: the target table)
TARGET = lazyos_target.linux_triple()
OUT_DIR = ROOT / "target" / "abi" / "fixtures"
NAMES = [
    "hello",
    "alloc",
    "hashmap",
    "file",
    "time",
    "thread",
    "syncstress",
    "fsstress",
    "memstress",
    "bigapp",
    "jitmem",
    "filemap",
    "procstress",
    "sigstress",
    "fpsig",
    "avx",
    "threadsig",
    "alarm",
    "epollstress",
    "msgpoll",
    "unixstress",
    "threadreap",
    "forkwrite",
    "seqpollout",
    "scmrights",
    "persist",
    "statxio",
    "cwd",
    "fsops",
    "hardlink",
    "fdinherit",
    "statmiss",
    "compat",
    "linuxapps",
    # Needs the jsc build: run by `tools/jsc/run.py`, not by the ABI bench.
    "jsc",
    # Needs a LazyVM stage: run by `tools/lazyvm/run.py`, not by the ABI bench.
    "lazyvm",
    # Needs a network: run by `tools/net/run.py --netd`, not by the ABI bench.
    "netfix",
    # Bulk TCP throughput: run by `tools/net/bulk.py`.
    "netbulk",
    # Storage throughput and exec time: run by `tools/perf/disk.py`.
    "diskbench",
    # The browser sandbox's attack stand-in: run by `tools/webkit/attack_run.py`.
    "sandboxprobe",
    # The Linux Test Project's runner: run by `tools/ltp/run.py`.
    "ltprun",
]


def run(cmd: list[str], env: dict | None = None) -> subprocess.CompletedProcess:
    return subprocess.run(cmd, cwd=ROOT, capture_output=True, text=True, env=env)


def linker_env() -> dict:
    """The environment to build for musl with: a host without a C compiler
    (Windows) links with the toolchain's own `rust-lld` instead of `cc`."""
    env = dict(os.environ)
    if shutil.which("cc") is None:
        env["CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER"] = "rust-lld"
        flags = "-C linker-flavor=ld.lld -C link-self-contained=yes"
        env["RUSTFLAGS"] = (env.get("RUSTFLAGS", "") + " " + flags).strip()
    return env


def ensure_target() -> bool:
    """Return True if the musl target is installed (adding it if needed)."""
    installed = run(["rustup", "target", "list", "--installed"])
    if TARGET in installed.stdout:
        return True
    added = run(["rustup", "target", "add", TARGET])
    if added.returncode != 0:
        print(f"warning: cannot add {TARGET}: {added.stderr.strip()}", file=sys.stderr)
        return False
    return True


def build_fixtures() -> dict[str, str]:
    """Build the Rust fixtures; an unbuildable host yields an empty map."""
    if not ensure_target():
        return {}
    build = run(
        [
            "cargo",
            "build",
            "--manifest-path",
            str(FIXTURES / "Cargo.toml"),
            "--target",
            TARGET,
            "--release",
        ],
        env=linker_env(),
    )
    if build.returncode != 0:
        print("warning: fixture build failed", file=sys.stderr)
        print(build.stderr[-2000:], file=sys.stderr)
        return {}
    release = FIXTURES / "target" / TARGET / "release"
    built: dict[str, str] = {}
    for name in NAMES:
        source = release / name
        if not source.is_file():
            continue
        dest = OUT_DIR / f"{name}.elf"
        dest.write_bytes(source.read_bytes())
        built[name] = str(dest)
    return built


#: `tlsfix` is its own workspace (it shares `nettls/crypto`, the TLS
#: clients' provider), so the other fixtures keep their lockfile.
TLSFIX = FIXTURES / "tlsfix"


def build_tlsfix() -> dict[str, str]:
    """Build the TLS fixture (docs/tls-plan.md §8); a failure is reported,
    never fatal, like the other fixtures."""
    if not ensure_target():
        return {}
    build = run(
        ["cargo", "build", "--manifest-path", str(TLSFIX / "Cargo.toml"),
         "--target", TARGET, "--release", "--locked"],
        env=linker_env(),
    )
    if build.returncode != 0:
        print("warning: tlsfix build failed", file=sys.stderr)
        print(build.stderr[-2000:], file=sys.stderr)
        return {}
    source = TLSFIX / "target" / TARGET / "release" / "tlsfix"
    if not source.is_file():
        print("warning: tlsfix binary missing after the build", file=sys.stderr)
        return {}
    dest = OUT_DIR / "tlsfix.elf"
    dest.write_bytes(source.read_bytes())
    return {"tlsfix": str(dest)}


def build_dynlink() -> dict[str, str]:
    """Build the dynamic-linking fixture (`tools/abi/dynlink.py`, zig): the
    program is `dynlink.elf` like any fixture; its interpreter, libraries and
    PIE twin land in `target/dynlink/` for `LAZYOS_DYNLINK=1`."""
    done = run([sys.executable, str(ROOT / "tools" / "abi" / "dynlink.py")])
    if done.returncode != 0:
        print("warning: dynlink build failed", file=sys.stderr)
        print(done.stderr[-2000:], file=sys.stderr)
        return {}
    try:
        built = json.loads(done.stdout)
    except ValueError:
        return {}
    if "dynlink" not in built:
        print("warning: dynlink not built (needs zig)", file=sys.stderr)
        return {}
    dest = OUT_DIR / "dynlink.elf"
    dest.write_bytes(Path(built["dynlink"]).read_bytes())
    return {"dynlink": str(dest)}


def build_busybox() -> dict[str, str]:
    """Fetch/build the pinned BusyBox, or report it unavailable."""
    shell = busybox.ensure_busybox()
    if shell is None:
        print("warning: busybox unavailable", file=sys.stderr)
        return {}
    dest = OUT_DIR / "busybox.elf"
    dest.write_bytes(shell.read_bytes())
    return {"busybox": str(dest)}


def main() -> int:
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    built = build_fixtures()
    built.update(build_tlsfix())
    built.update(build_dynlink())
    built.update(build_busybox())
    print(json.dumps(built, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
