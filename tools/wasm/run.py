#!/usr/bin/env python3
"""Run the kernel suite on the WebAssembly backend, in Node (stages WA1b, WA2).

Builds the `LAZYOS_TESTS` kernel for `wasm32-unknown-unknown`, runs it with
`tools/wasm/host/run.mjs` (a Worker per task, one running at a time: one CPU)
and parses the
same `TEST:` protocol as `tools/test/run.py` (`tools/test/protocol.py`).

A case the backend cannot run yet is listed, with its reason, in
`kernel/src/tests/wasm_skip.txt`; the kernel prints `TEST:<name>:SKIP:<reason>`
for it instead of running it. A case that stops the kernel (a trap, a panic,
a stall) is a FAIL: the host starts a fresh kernel at the next case, so the
rest of the suite still runs.

Exit status is non-zero on any FAIL, a run that never finished, a boot that
failed, or a skip-list line that names no case.

Usage
-----
    python tools/wasm/run.py                     # build + run every case
    python tools/wasm/run.py --filter mem_       # only cases whose name contains mem_
    python tools/wasm/run.py --soak              # the long soaks too (LAZYOS_SMP_SOAK=1)
    python tools/wasm/run.py --no-build          # run the kernel built last
    python tools/wasm/run.py --node <path>       # a node binary not on PATH
"""

from __future__ import annotations

import argparse
import os
import re
import shutil
import subprocess
import sys
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools" / "test"))
from protocol import is_trusted_reason, parse_serial, wasm_skips  # noqa: E402
from serialwatch import RE_START  # noqa: E402

TARGET = "wasm32-unknown-unknown"
TARGET_DIR = ROOT / "target" / "wasm"
KERNEL = TARGET_DIR / TARGET / "debug" / "kernel.wasm"
RUNNER = ROOT / "tools" / "wasm" / "host" / "run.mjs"
LOG = TARGET_DIR / "suite.log"
#: The target features of a kernel whose Workers share one memory.
WASM_RUSTFLAGS = "-C target-feature=+atomics,+bulk-memory,+mutable-globals"
#: Where Windows hosts often keep node when it is not on PATH (nvm).
NODE_FALLBACKS = [Path("C:/ProgramData/nvm/v24.15.0/node.exe")]
#: Node 22.4 is the oldest with every API the host uses
#: (`process.getBuiltinModule`, `host/port.mjs`; the global `WebSocket`
#: the browser driver talks to Chrome and Firefox with, `host/cdp.mjs`
#: and `host/bidi.mjs`).
NODE_OLDEST = (22, 4)

RE_STOPPED = re.compile(r"^WASM:STOPPED:case=(-?\d+):(.*)$")
RE_END = re.compile(r"^WASM:END:([^:]+):restarts=(\d+)$")
RE_PANIC = re.compile(r"^LazyOS PANIC: (.*)$")
RE_CASE = re.compile(r"^TEST:([^:]+):INFO:case=\d+$")


def find_node(given: str | None) -> str:
    """`--node`, then `node` on PATH, then the known install places."""
    if given:
        return given
    found = shutil.which("node")
    if found:
        return found
    for path in NODE_FALLBACKS:
        if path.is_file():
            return str(path)
    sys.exit("node not found: install Node 22 or newer, or pass --node")


def check_node(node: str) -> None:
    version = subprocess.run([node, "--version"], capture_output=True, text=True, check=True)
    have = tuple(int(part) for part in version.stdout.strip().lstrip("v").split(".")[:2])
    if have < NODE_OLDEST:
        oldest = ".".join(map(str, NODE_OLDEST))
        sys.exit(f"{node} is Node {'.'.join(map(str, have))}; the host needs {oldest} or newer")


def build(filter_: str | None, soak: bool) -> None:
    """The test kernel for wasm32, in a target dir of its own."""
    env = dict(os.environ)
    env["LAZYOS_TESTS"] = "1"
    if soak:
        env["LAZYOS_SMP_SOAK"] = "1"
    else:
        env.pop("LAZYOS_SMP_SOAK", None)
    env.setdefault("CARGO_BUILD_JOBS", "6")
    # A Worker per task shares the kernel's memory (stage WA2): the module
    # imports a shared memory, which needs atomics and bulk memory in every
    # object, `core` and `alloc` included (hence `-Zbuild-std`).
    env["CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS"] = WASM_RUSTFLAGS
    if filter_ is not None:
        env["LAZYOS_TEST_FILTER"] = filter_
    else:
        env.pop("LAZYOS_TEST_FILTER", None)
    command = [
        "cargo", "build", "-p", "kernel", "--target", TARGET,
        "-Zbuild-std=core,alloc", "--target-dir", str(TARGET_DIR),
    ]
    print("building:", " ".join(command), flush=True)
    subprocess.run(command, cwd=ROOT, env=env, check=True)


def run(node: str, stall_seconds: int) -> str:
    """Run the suite; echo nothing but keep the whole output in `LOG`."""
    command = [node, str(RUNNER), str(KERNEL), "--stall-seconds", str(stall_seconds)]
    print("running:", " ".join(command), flush=True)
    LOG.parent.mkdir(parents=True, exist_ok=True)
    with LOG.open("w", encoding="utf-8", newline="\n") as log:
        subprocess.run(command, cwd=ROOT, stdout=log, stderr=subprocess.STDOUT, check=True)
    return LOG.read_text(encoding="utf-8", errors="replace")


def stopped_cases(text: str) -> tuple[list[dict], int]:
    """A FAIL for each case a stop ended: the case whose START came last,
    with the panic message (if one was printed) and the host's reason; and
    how many stops came between cases, which no case can answer for."""
    results = []
    current = None
    panic = ""
    unattributed = 0
    for line in text.splitlines():
        line = line.strip()
        if match := RE_START.match(line):
            current, panic = match.group(1), ""
        elif match := RE_PANIC.match(line):
            panic = match.group(1)
        elif line.startswith("TEST:") and current and line.startswith(f"TEST:{current}:"):
            if not line.endswith(":START") and ":INFO:" not in line and ":PROGRESS:" not in line:
                current = None
        elif match := RE_STOPPED.match(line):
            if current is None:
                unattributed += 1
                continue
            detail = f"stopped ({match.group(2)})" + (f": {panic}" if panic else "")
            results.append({"name": current, "status": "fail", "detail": detail})
            current = None
    return results, unattributed


def missing_cases(text: str, tests: list[dict]) -> list[str]:
    """Cases the kernel announced (`INFO:case=`) that have no result."""
    announced = {m.group(1) for line in text.splitlines() if (m := RE_CASE.match(line.strip()))}
    return sorted(announced - {test["name"] for test in tests})


def judge(text: str, filtered: bool) -> tuple[list[dict], list[str]]:
    """Every case's result, and what makes the run fail besides a FAIL."""
    stopped, unattributed = stopped_cases(text)
    tests = parse_serial(text)["tests"] + stopped
    problems = []
    lines = [line.strip() for line in text.splitlines()]
    ends = [m for line in lines if (m := RE_END.match(line))]
    if not ends:
        problems.append("the runner never printed WASM:END (it was killed?)")
    elif ends[-1].group(1) == "boot":
        problems.append("the kernel stopped before its first case: the boot is broken")
    elif not any(line.startswith("TEST:SUMMARY:") for line in lines):
        problems.append("the suite never printed TEST:SUMMARY: the run ended early")
    if unattributed:
        problems.append(f"the kernel stopped {unattributed} time(s) between cases")
    missing = missing_cases(text, tests)
    if missing:
        problems.append(f"cases announced with no result: {', '.join(missing)}")
    if not filtered:
        # The `trusted` lines are the x86-64 run's to check (some name
        # x86-64-only cases); every other line must name a case run here.
        seen = {test["name"] for test in tests}
        listed = {name for name, reason in wasm_skips().items() if not is_trusted_reason(reason)}
        stale = sorted(listed - seen)
        if stale:
            problems.append(f"wasm_skip.txt names cases that do not exist: {', '.join(stale)}")
    passed_but_listed = [t["name"] for t in tests if t["status"] == "pass" and t["name"] in wasm_skips()]
    if passed_but_listed:
        problems.append(f"skipped cases ran and passed: {', '.join(passed_but_listed)}")
    return tests, problems


def report(tests: list[dict], problems: list[str]) -> int:
    counts = Counter(test["status"] for test in tests)
    reasons = Counter(test["detail"].split(" ")[0] for test in tests if test["status"] == "skip")
    for test in tests:
        if test["status"] == "fail":
            print(f"FAIL {test['name']}: {test['detail']}")
    print(f"\nWASM summary: PASS={counts['pass']} FAIL={counts['fail']} SKIP={counts['skip']}")
    for reason, count in sorted(reasons.items(), key=lambda item: (-item[1], item[0])):
        print(f"  skipped, {reason}: {count}")
    print(f"log: {LOG}")
    for problem in problems:
        print(f"error: {problem}", file=sys.stderr)
    return 1 if counts["fail"] or problems or not tests else 0


def main() -> int:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("--node", help="the node binary (default: PATH, then known places)")
    parser.add_argument("--no-build", action="store_true", help="run the kernel built last")
    parser.add_argument("--filter", help="build with LAZYOS_TEST_FILTER (cases whose name has it)")
    parser.add_argument(
        "--soak", action="store_true",
        help="build with LAZYOS_SMP_SOAK=1: the suite's long soaks, as tools/test/run.py --soak",
    )
    parser.add_argument(
        "--stall-seconds", type=int,
        help="a case silent this long is stopped and failed (default: 300, 900 with --soak, "
        "whose soaks print only when they end; a soak of timed waits takes minutes here, "
        "where a deadline ends at the tick)",
    )
    args = parser.parse_args()
    node = find_node(args.node)
    check_node(node)
    if not args.no_build:
        build(args.filter, args.soak)
    elif not KERNEL.is_file():
        sys.exit(f"--no-build given but {KERNEL} does not exist")
    text = run(node, args.stall_seconds or (900 if args.soak else 300))
    tests, problems = judge(text, filtered=args.filter is not None or args.no_build)
    return report(tests, problems)


if __name__ == "__main__":
    raise SystemExit(main())
