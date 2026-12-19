#!/usr/bin/env python3
"""Type-check the neutral kernel for the CPUs other than x86-64.

docs/arch-abstraction-plan.md, stages A9 and WA1b. The kernel builds one CPU
backend and one machine, picked by `cfg(target_arch)`: on wasm32 that is the
WebAssembly pair (`kernel/src/arch/wasm/`, `kernel/src/platform/web/`), on
every other target but x86-64 the `null` pair (`kernel/src/arch/null/`,
`kernel/src/platform/null/`), whose functions are `unimplemented!()`.
`cargo check -p kernel` for such a target then proves the neutral kernel
names no x86 item: no `x86_64` crate
(a dependency only x86-64 builds), no `core::arch::x86_64`, no backend
module the `null` backend lacks, no `usize` that must be 64 bits. That is
what `check_leaks.py`, a line scanner, cannot see.

Checked, on `aarch64-unknown-none` and `wasm32-unknown-unknown`:

    kernel          the default build, the SMP build (`LAZYOS_SMP=1`) and
                    the suite's build (`LAZYOS_TESTS=1`)
    lazyos-sys      the native syscall library (`raw/none.rs` on aarch64,
                    `raw/wasm32.rs` on wasm32)

A check fails on an error, and on a warning in the kernel other than dead
code: neither backend has a program to call the kernel yet
(`arch/{null,wasm}/gates.rs` keep the gates' callees alive), so the Linux
personality's handlers, which only an ABI backend's syscall table names,
are dead there and say so. Any other
warning (an unused import, an unused variable) is a `cfg` gap. The suite's
build fails on errors only: the suite is linted on no target (its x86-64
build has unused imports of its own), and what this proves of it is that
every case names nothing but the seams (stage WA1).

`--casts` also reports, as information and never as a failure, how many
casts from a 64-bit integer to `usize` clippy's `cast_possible_truncation`
finds in the neutral kernel for wasm32 (stage WA0b): each truncates on a
32-bit target unless a guard before it bounds the value, so WA1 watches the
count fall (docs/architecture/portability.md, "What WA0b decided").

Needs the `rust-src` component (`-Zbuild-std`), which `rust-toolchain.toml`
installs; no other target is downloaded. The checks share one target
directory, `target/archcheck`, so they never wait on a build's lock.
"""

from __future__ import annotations

import argparse
import json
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
    "tests": {"LAZYOS_TESTS": "1"},
}
# The builds whose warnings do not fail the check (errors still do).
ERRORS_ONLY = frozenset({"tests"})
# The lint of a dead-code warning (`never used`, `never read`, `never
# constructed`), by its code: `unused_assignments` says "never read" too
# and is not dead code.
DEAD_CODE = "dead_code"
# A cast clippy says may truncate on a 32-bit target, and the trees that
# are a backend rather than neutral code.
WIDE_CAST = re.compile(r"casting `[iu]64` to `[iu]size`")
BACKEND_TREES = (
    "kernel/src/arch/x86_64/",
    "kernel/src/platform/pc/",
    "kernel/src/arch/null/",
    "kernel/src/platform/null/",
    "kernel/src/arch/wasm/",
    "kernel/src/platform/web/",
)


def diagnostics(output: str) -> list[dict]:
    """The compiler's messages in `cargo --message-format
    json-diagnostic-short` output: level, lint or error code, file of the
    primary span (empty for none) and the one-line rendering."""
    found = []
    for line in output.splitlines():
        try:
            record = json.loads(line)
        except json.JSONDecodeError:
            continue
        message = record.get("message") if record.get("reason") == "compiler-message" else None
        if not message:
            continue
        spans = [span for span in message.get("spans") or [] if span.get("is_primary")]
        found.append({
            "level": message.get("level", ""),
            "code": (message.get("code") or {}).get("code", ""),
            "file": spans[0]["file_name"].replace("\\", "/") if spans else "",
            "text": (message.get("rendered") or message.get("message", "")).strip(),
        })
    return found


def problems(output: str, package_dir: str, errors_only: bool = False) -> tuple[list[str], int]:
    """The diagnostics that fail a check in `cargo --message-format
    json-diagnostic-short` output (every error but the closing "could not
    compile"; unless `errors_only`, a warning in `package_dir` that is not
    the `dead_code` lint), and how many dead-code warnings there were."""
    found, dead = [], 0
    prefix = package_dir.replace("\\", "/").rstrip("/") + "/"
    for diagnostic in diagnostics(output):
        if diagnostic["level"] == "error":
            if not diagnostic["text"].startswith("error: could not compile"):
                found.append(diagnostic["text"])
        elif diagnostic["level"] != "warning":
            continue
        elif diagnostic["code"] == DEAD_CODE:
            dead += 1
        elif not errors_only and diagnostic["file"].startswith(prefix):
            found.append(diagnostic["text"])
    return found, dead


def clean_env(extra: dict[str, str]) -> dict[str, str]:
    """This environment without the image's build switches, plus `extra`:
    the kernel's `build.rs` reads `LAZYOS_*`, so a switch left set in the
    shell would change what is checked."""
    env = {key: value for key, value in os.environ.items() if not key.startswith("LAZYOS_")}
    env.setdefault("CARGO_BUILD_JOBS", "6")
    env.update(extra)
    return env


def check(
    package: str, target: str, extra: dict[str, str], errors_only: bool = False
) -> tuple[list[str], int]:
    command = [
        "cargo", "check", "-p", package, "--target", target,
        "-Zbuild-std=core,alloc", "--target-dir", str(TARGET_DIR),
        "--message-format", "json-diagnostic-short",
    ]
    run = subprocess.run(
        command, cwd=ROOT, env=clean_env(extra), capture_output=True, text=True,
        encoding="utf-8", errors="replace",
    )
    package_dir = "kernel" if package == "kernel" else f"libs/{package}"
    found, dead = problems(run.stdout + run.stderr, package_dir, errors_only)
    if run.returncode != 0 and not found:
        found = [f"cargo exited {run.returncode}:"] + (run.stderr.strip().splitlines()[-20:])
    return found, dead


def wide_casts(output: str) -> int:
    """How many distinct places in the neutral kernel cast a 64-bit integer
    to `usize`, in `cargo clippy --message-format json` output."""
    places = set()
    for line in output.splitlines():
        if not line.startswith("{"):
            continue
        try:
            message = json.loads(line).get("message") or {}
        except json.JSONDecodeError:
            continue
        code = (message.get("code") or {}).get("code")
        if code != "clippy::cast_possible_truncation" or not WIDE_CAST.search(message.get("message", "")):
            continue
        for span in message.get("spans", []):
            name = span["file_name"].replace("\\", "/")
            if span["is_primary"] and name.startswith("kernel/src/") and not name.startswith(BACKEND_TREES):
                places.add((name, span["line_start"], span["column_start"]))
    return len(places)


def report_casts(target: str) -> None:
    """Print the `wide_casts` count for `target` (information only)."""
    command = [
        "cargo", "clippy", "-p", "kernel", "--target", target,
        "-Zbuild-std=core,alloc", "--target-dir", str(TARGET_DIR),
        "--message-format", "json", "--", "-W", "clippy::cast_possible_truncation",
    ]
    run = subprocess.run(
        command, cwd=ROOT, env=clean_env({}), capture_output=True, text=True,
        encoding="utf-8", errors="replace",
    )
    count = wide_casts(run.stdout)
    # Clippy exits 101 on the null platform's deny-level lints in `dev/`
    # (`irq::LINES` is 0) and still reports every warning; no count at all
    # means it never got as far as the lints.
    if count == 0 and run.returncode != 0:
        print(f"WARN  {target}  kernel: clippy exited {run.returncode} before counting casts")
        return
    print(f"INFO  {target}  kernel: {count} casts from a 64-bit integer to usize")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--target", action="append", choices=TARGETS, help="only this target (repeatable)")
    parser.add_argument(
        "--config", action="append", choices=sorted(KERNEL_CONFIGS), help="only this kernel build (repeatable)"
    )
    parser.add_argument(
        "--casts", action="store_true",
        help="also count the 64-bit to usize casts of the neutral kernel on wasm32 (information)",
    )
    args = parser.parse_args(argv)
    targets = args.target or list(TARGETS)
    configs = args.config or list(KERNEL_CONFIGS)

    failed = False
    for target in targets:
        jobs = [
            (f"kernel ({name})", "kernel", KERNEL_CONFIGS[name], name in ERRORS_ONLY) for name in configs
        ]
        jobs.append(("lazyos-sys", "lazyos-sys", {}, False))
        for label, package, extra, errors_only in jobs:
            found, dead = check(package, target, extra, errors_only)
            verdict = "FAIL" if found else "PASS"
            note = f", {dead} dead-code warnings" if dead else ""
            print(f"{verdict}  {target}  {label}{note}")
            for line in found:
                print(f"        {line}")
            failed |= bool(found)
    if args.casts:
        report_casts("wasm32-unknown-unknown")
    if failed:
        print(
            "check_targets: the neutral kernel names something only x86-64 has; put it behind "
            "a seam (docs/architecture/portability.md)",
            file=sys.stderr,
        )
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
