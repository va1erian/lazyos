#!/usr/bin/env python3
"""Boot the WebAssembly kernel with its services, in Node (stage WA2b).

The verification of stage WA2 (docs/arch-abstraction-plan.md): the kernel
built for `wasm32-unknown-unknown` as a services image (`LAZYOS_SERVICES=1`,
no test suite) boots in Node (`tools/wasm/host/boot.mjs`), a Worker per
task, from a boot volume on a memory disk (`Handoff.ramdisk`, written by
`build_support/wasm_volume.rs`: the OS volume's directories, the default
account database and the native programs built for wasm32), and `init`
starts `messengerd`, `keyd`, `confd`, `accountsd` and `logd`, each a
WebAssembly module on a memory of its own. The judge (`judge.py`) reads
their ready markers (`INIT:READY name=<service>`) from the console, which
mirrors every program's trace line, and fails on a missing or late one, a
panic, a trap, or a run that did not end by seeing them all.

Usage
-----
    python tools/wasm/boot.py                  # build everything, boot, judge
    python tools/wasm/boot.py --no-build       # boot what was built last
    python tools/wasm/boot.py --seconds 300    # a slower host
    python tools/wasm/boot.py --node <path>    # a node binary not on PATH
"""

from __future__ import annotations

import argparse
import os
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools" / "wasm"))

import programs  # noqa: E402
from judge import SERVICES, expected, judge  # noqa: E402
from run import TARGET, WASM_RUSTFLAGS, check_node, find_node  # noqa: E402

TARGET_DIR = ROOT / "target" / "wasm-boot"
KERNEL = TARGET_DIR / TARGET / "debug" / "kernel.wasm"
VOLUME = TARGET_DIR / "volume.img"
LOG = TARGET_DIR / "boot.log"
RUNNER = ROOT / "tools" / "wasm" / "host" / "boot.mjs"


def build_kernel() -> None:
    """The services kernel for wasm32, in a target dir of its own."""
    env = {k: v for k, v in os.environ.items() if not k.startswith("LAZYOS_")}
    env["LAZYOS_SERVICES"] = "1"
    env.setdefault("CARGO_BUILD_JOBS", "6")
    env["CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS"] = WASM_RUSTFLAGS
    command = [
        "cargo", "build", "-p", "kernel", "--target", TARGET,
        "-Zbuild-std=core,alloc", "--target-dir", str(TARGET_DIR),
    ]
    print("building:", " ".join(command), flush=True)
    subprocess.run(command, cwd=ROOT, env=env, check=True)


def build_volume() -> None:
    """The boot volume, from the programs `programs.py` built."""
    env = dict(os.environ)
    env.setdefault("CARGO_BUILD_JOBS", "6")
    command = [
        "cargo", "run", "--quiet", "-p", "build-support-tests", "--bin", "wasm-volume", "--",
        str(VOLUME), str(programs.OUT),
    ]
    print("writing:", " ".join(command), flush=True)
    TARGET_DIR.mkdir(parents=True, exist_ok=True)
    subprocess.run(command, cwd=ROOT, env=env, check=True, stdout=subprocess.DEVNULL)


def boot(node: str, seconds: int) -> str:
    """Run the boot; keep the whole console in `LOG`."""
    command = [node, str(RUNNER), str(KERNEL), "--ramdisk", str(VOLUME),
               "--seconds", str(seconds)]
    for text in expected():
        command += ["--expect", text]
    print("booting:", " ".join(command), flush=True)
    with LOG.open("w", encoding="utf-8", newline="\n") as log:
        subprocess.run(command, cwd=ROOT, stdout=log, stderr=subprocess.STDOUT, check=True)
    return LOG.read_text(encoding="utf-8", errors="replace")


def main() -> int:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("--node", help="the node binary (default: PATH, then known places)")
    parser.add_argument("--no-build", action="store_true",
                        help="boot the kernel, programs and volume built last")
    parser.add_argument("--seconds", type=int, default=180,
                        help="give up on the ready lines after this long (default 180)")
    args = parser.parse_args()
    node = find_node(args.node)
    check_node(node)
    if not args.no_build:
        build_kernel()
        programs.build()
        if programs.check(node):
            return 1
        build_volume()
    for path in (KERNEL, VOLUME):
        if not path.is_file():
            sys.exit(f"{path} does not exist: run without --no-build")
    text = boot(node, args.seconds)
    ready, problems = judge(text)
    for service in SERVICES:
        print(f"  {service}: " + (f"ready at tick {ready[service]}" if service in ready else "not ready"))
    print(f"log: {LOG}")
    for problem in problems:
        print(f"error: {problem}", file=sys.stderr)
    print("WASM boot: " + ("FAIL" if problems else "PASS"))
    return 1 if problems else 0


if __name__ == "__main__":
    raise SystemExit(main())
