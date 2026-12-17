#!/usr/bin/env python3
"""Ratchet the timer polls: per-file counts may only go down.

docs/architecture/event-rings-and-wait-sets.md (issue #1047, E4). A service
or app learns that it has work from its wait set: an endpoint, a topic
subscription's notification, a kernel doorbell. A loop that instead wakes on
a timer to look (a `Deadline::Poll` receive in a paced loop, a `*POLL*`
interval) costs a wake per period on an idle machine and answers a change
up to one period late. This lint is the progress bar of that migration: a
new file with a poll fails, a file whose count rises fails, and a file that
improves must lower its entry (`--update-baseline`), so saved headroom
cannot be spent on a new poll.

A hit is one of:

    const LINK_POLL_TICKS: u64 = 50;     a poll interval (TICKS, MILLIS,
    const POLL_MS: u32 = 10;             MS or NS by name)
    endpoint.recv(&mut buf, Deadline::Poll)
    wait::wait_any(&endpoints, ...)      the bitmask wait the sets replace
                                         (E5 deletes it)

Not hits: the client libraries that define `Deadline::Poll` (a non-blocking
receive is their primitive, not a poll loop), the kernel (it has no wait
set of its own to park on), tests, and vendored code. A poll that has a
reason to stay (hardware with no interrupt, a remote clock) keeps its
baseline entry; it is counted, not forbidden.
"""

from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BASELINE = Path(__file__).with_name("poll_baseline.json")

POLL = re.compile(
    r"\bconst\s+[A-Z0-9_]*POLL[A-Z0-9_]*_(?:TICKS|MILLIS|MS|NS)\s*:"
    r"|\bDeadline::Poll\b"
    r"|\bwait_any\s*\("
)

# Code that loops: services, commands, apps and their libraries.
TREES = ("user/", "xui-app/", "lazyrad-os/", "libs/")

# The receive primitive itself, the kernel, tests and upstream code.
EXCLUDED_PREFIXES = (
    "libs/messenger/src/client/",
    "libs/lazyos-sys/src/",
    "libs/generated/",
)
EXCLUDED_PARTS = ("vendor/", "/tests/", "/target/", "/examples/")


def tracked_rust_files(root: Path) -> list[str]:
    """The repo's `.rs` files, relative paths. Outside a git repo (a test's
    temp tree) the directory is walked instead."""
    out = subprocess.run(
        ["git", "ls-files", "--cached", "--others", "--exclude-standard", "*.rs"],
        cwd=root, capture_output=True, text=True,
    )
    if out.returncode == 0:
        return [line for line in out.stdout.splitlines() if line]
    return [
        path.relative_to(root).as_posix()
        for path in sorted(root.rglob("*.rs"))
        if ".git" not in path.parts and "/target/" not in path.as_posix()
    ]


def in_scope(path: str) -> bool:
    """Whether `path` is scanned: a looping tree, not a test or excluded."""
    name = path.rsplit("/", 1)[-1]
    return (
        path.startswith(TREES)
        and not path.startswith(EXCLUDED_PREFIXES)
        and not any(part in path for part in EXCLUDED_PARTS)
        and not name.endswith(("_tests.rs", "_test.rs"))
        and name not in ("tests.rs", "test_fake.rs", "test_mock.rs")
    )


def strip_comments(text: str) -> str:
    """`text` with `//` comments blanked (line numbers kept), so a doc
    comment that names a poll is not one."""
    return re.sub(r"//[^\n]*", "", text)


def scan_text(text: str) -> list[int]:
    """Lines of one file's text with a poll."""
    code = strip_comments(text)
    return [code.count("\n", 0, match.start()) + 1 for match in POLL.finditer(code)]


def scan(root: Path) -> dict[str, list[int]]:
    result: dict[str, list[int]] = {}
    for path in tracked_rust_files(root):
        if not in_scope(path):
            continue
        file = root / path
        if not file.is_file():
            continue
        hits = scan_text(file.read_text(encoding="utf-8", errors="replace"))
        if hits:
            result[path] = hits
    return result


def ratchet(found: dict[str, list], baseline: dict[str, int]) -> list[str]:
    """What is wrong with the counts against the saved baseline: a file with
    more polls than it had (or any in a file with none), and a file with
    fewer that left its entry too high."""
    problems = []
    for path in sorted(set(found) | set(baseline)):
        now, was = len(found.get(path, [])), baseline.get(path, 0)
        if now > was:
            problems.append(
                f"{path}: {now} timer poll(s), baseline {was}: wait for the source "
                f"in a wait set (docs/architecture/event-rings-and-wait-sets.md)"
            )
        elif now < was:
            problems.append(
                f"{path}: {now} timer poll(s), baseline {was}: lower it with "
                f"`python tools/sync/check_polls.py --update-baseline`"
            )
    return problems


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument(
        "--ratchet",
        action="store_true",
        help=f"fail when a file has more polls than {BASELINE.name} (or fewer: lower it)",
    )
    parser.add_argument(
        "--update-baseline", action="store_true", help=f"rewrite {BASELINE.name} from the tree"
    )
    parser.add_argument("--baseline", type=Path, default=BASELINE, help=argparse.SUPPRESS)
    parser.add_argument("--root", type=Path, default=ROOT)
    parser.add_argument("--verbose", "-v", action="store_true", help="list every hit line")
    args = parser.parse_args(argv)

    found = scan(args.root)
    for path in sorted(found, key=lambda p: (-len(found[p]), p)):
        print(f"{len(found[path]):4d}  {path}")
        if args.verbose:
            for line in found[path]:
                print(f"        {line}: timer poll")
    total = sum(len(hits) for hits in found.values())
    print(f"{total:4d}  total, {len(found)} files")

    if args.update_baseline:
        counts = {path: len(found[path]) for path in sorted(found)}
        args.baseline.write_text(json.dumps(counts, indent=1) + "\n", encoding="utf-8")
        print(f"wrote {args.baseline.name}: {total} polls in {len(counts)} files")
        return 0
    if args.ratchet:
        saved = (
            json.loads(args.baseline.read_text(encoding="utf-8")) if args.baseline.is_file() else {}
        )
        problems = ratchet(found, saved)
        for problem in problems:
            print(f"RATCHET  {problem}", file=sys.stderr)
        if problems:
            print("check_polls: wake on a wait set, not a timer (issue #1047)", file=sys.stderr)
            return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
