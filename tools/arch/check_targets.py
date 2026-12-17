#!/usr/bin/env python3
"""Type-check the neutral kernel for CPUs that have no backend yet.

docs/arch-abstraction-plan.md, stage A9. The kernel builds one CPU backend
and one machine, picked by `cfg(target_arch)`; on every target but x86-64
that is the `null` pair (`kernel/src/arch/null/`, `kernel/src/platform/null/`),
whose functions are `unimplemented!()`. `cargo check -p kernel` for such a
target then proves the neutral kernel names no x86 item: no `x86_64` crate
(a dependency only x86-64 builds), no `core::arch::x86_64`, no backend
module the `null` backend lacks, no `usize` that must be 64 bits. That is
what `check_leaks.py`, a line scanner, cannot see.

Checked, on `aarch64-unknown-none` and `wasm32-unknown-unknown`:

    kernel          the default build and the SMP build (`LAZYOS_SMP=1`)
    lazyos-sys      the native syscall library (`raw/none.rs`)

A check fails on an error, and on a warning in the kernel other than dead
code: the `null` backend calls nothing (`arch/null/gates.rs` keeps the
gates' callees alive), so the Linux personality's handlers, which only an
ABI backend's syscall table names, are dead there and say so. Any other
warning (an unused import, an unused variable) is a `cfg` gap.

Needs the `rust-src` component (`-Zbuild-std`), which `rust-toolchain.toml`
installs; no other target is downloaded. The checks share one target
directory, `target/archcheck`, so they never wait on a build's lock.
"""

from __future__ import annotations

import argparse
import os
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
TARGET_DIR = ROOT / "target" / "archcheck"

TARGETS = ("aarch64-unknown-none", "wasm32-unknown-unknown")
# What each kernel build sets on top of a clean environment.
KERNEL_CONFIGS = {
    "default": {},
    "smp": {"LAZYOS_SMP": "1"},
}
# A dead-code warning (`never used`, `never read`, `never constructed`).
DEAD_CODE = re.compile(r"\bis never (?:used|read|constructed)\b|\bare never (?:used|read|constructed)\b")
DIAGNOSTIC = re.compile(r"^(?P<file>[^\s:][^:]*):\d+:\d+: (?P<level>error|warning)(?:\[\w+\])?: (?P<text>.*)$")


def problems(output: str, package_dir: str) -> tuple[list[str], int]:
    """The diagnostics that fail a check in `cargo --message-format short`
    output (every error; a warning in `package_dir` that is not dead code),
    and how many dead-code warnings there were."""
    found, dead = [], 0
    prefix = package_dir.replace("\\", "/").rstrip("/") + "/"
    for line in output.splitlines():
        if line.startswith("error"):
            # `error: could not compile ...` and other summary errors.
            if not line.startswith("error: could not compile"):
                found.append(line)
            continue
        match = DIAGNOSTIC.match(line)
        if match is None:
            continue
        if match["level"] == "error":
            found.append(line)
        elif DEAD_CODE.search(match["text"]):
            dead += 1
        elif match["file"].replace("\\", "/").startswith(prefix):
            found.append(line)
    return found, dead


def clean_env(extra: dict[str, str]) -> dict[str, str]:
    """This environment without the image's build switches, plus `extra`:
    the kernel's `build.rs` reads `LAZYOS_*`, so a switch left set in the
    shell would change what is checked."""
    env = {key: value for key, value in os.environ.items() if not key.startswith("LAZYOS_")}
    env.setdefault("CARGO_BUILD_JOBS", "6")
    env.update(extra)
    return env


def check(package: str, target: str, extra: dict[str, str]) -> tuple[list[str], int]:
    command = [
        "cargo", "check", "-p", package, "--target", target,
        "-Zbuild-std=core,alloc", "--target-dir", str(TARGET_DIR),
        "--message-format", "short",
    ]
    run = subprocess.run(
        command, cwd=ROOT, env=clean_env(extra), capture_output=True, text=True,
        encoding="utf-8", errors="replace",
    )
    package_dir = "kernel" if package == "kernel" else f"libs/{package}"
    found, dead = problems(run.stdout + run.stderr, package_dir)
    if run.returncode != 0 and not found:
        found = [f"cargo exited {run.returncode}:"] + (run.stderr.strip().splitlines()[-20:])
    return found, dead


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--target", action="append", choices=TARGETS, help="only this target (repeatable)")
    parser.add_argument(
        "--config", action="append", choices=sorted(KERNEL_CONFIGS), help="only this kernel build (repeatable)"
    )
    args = parser.parse_args(argv)
    targets = args.target or list(TARGETS)
    configs = args.config or list(KERNEL_CONFIGS)

    failed = False
    for target in targets:
        jobs = [(f"kernel ({name})", "kernel", KERNEL_CONFIGS[name]) for name in configs]
        jobs.append(("lazyos-sys", "lazyos-sys", {}))
        for label, package, extra in jobs:
            found, dead = check(package, target, extra)
            verdict = "FAIL" if found else "PASS"
            note = f", {dead} dead-code warnings" if dead else ""
            print(f"{verdict}  {target}  {label}{note}")
            for line in found:
                print(f"        {line}")
            failed |= bool(found)
    if failed:
        print(
            "check_targets: the neutral kernel names something only x86-64 has; put it behind "
            "a seam (docs/architecture/portability.md)",
            file=sys.stderr,
        )
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
