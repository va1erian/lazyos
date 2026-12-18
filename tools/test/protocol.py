"""The kernel suite's `TEST:` protocol, shared by the QEMU runner
(`tools/test/run.py`) and the WebAssembly runner (`tools/wasm/run.py`).

    TEST:<name>:START               (before the test runs: names it if it hangs)
    TEST:<name>:PASS
    TEST:<name>:FAIL:<detail>
    TEST:<name>:SKIP:<reason>       (a backend that cannot run the case)
    TEST:SUMMARY:PASS=<n> FAIL=<n>
    TEST:<name>:INFO:<detail>       (informational, e.g. soak timing)
    TEST:<name>:PROGRESS:<detail>   (informational progress)

A case that hands the syscall surface kernel buffers under the suite's
trusted-pointer mode prints `TEST:<name>:INFO:trusted=<n>` on x86-64. Such a
case cannot run where a program's memory is not the kernel's, so the
WebAssembly backend skips it by name (`kernel/src/tests/wasm_skip.txt`,
reason `trusted`). The x86-64 run owns those lines, both ways
([`trusted_mismatch`]): a trusted case missing from the list would run on
WebAssembly with a kernel buffer, and a listed one that no longer leans on
trusted pointers (converted to `tests::UserBuf`) should run there. The
WebAssembly run (`tools/wasm/run.py`) owns the other lines.
"""

from __future__ import annotations

import re
from pathlib import Path

from serialwatch import RE_RESULT

RE_SUMMARY = re.compile(r"^TEST:SUMMARY:PASS=(\d+) FAIL=(\d+)\s*$")
RE_INFO = re.compile(r"^TEST:([^:]+):(INFO|PROGRESS):(.*)$")
RE_SKIP = re.compile(r"^TEST:([^:]+):SKIP:(.*)$")
RE_TRUSTED = re.compile(r"^TEST:([^:]+):INFO:trusted=(\d+)\s*$")

ROOT = Path(__file__).resolve().parents[2]
#: The cases the WebAssembly backend refuses, one `<name> <reason>` a line.
WASM_SKIPS = ROOT / "kernel" / "src" / "tests" / "wasm_skip.txt"


def parse_serial(text: str) -> dict:
    """Parse TEST: lines into a report payload: results (pass, fail, skip),
    the informational lines and the kernel's own summary (the last one)."""
    results: list[dict] = []
    info: list[str] = []
    summary: dict | None = None
    for line in text.splitlines():
        line = line.strip()
        match = RE_SUMMARY.match(line)
        if match:
            summary = {"pass": int(match.group(1)), "fail": int(match.group(2))}
            continue
        match = RE_RESULT.match(line)
        if match:
            name, status, detail = match.group(1), match.group(2), match.group(3) or ""
            results.append(
                {
                    "name": name,
                    "status": "pass" if status == "PASS" else "fail",
                    "detail": detail.strip(),
                }
            )
            continue
        match = RE_SKIP.match(line)
        if match:
            results.append({"name": match.group(1), "status": "skip", "detail": match.group(2).strip()})
            continue
        if RE_INFO.match(line):
            info.append(line)
    return {"tests": results, "info": info, "reported": summary}


def trusted_cases(info: list[str]) -> set[str]:
    """The cases an x86-64 run reported leaning on trusted pointers."""
    return {match.group(1) for line in info if (match := RE_TRUSTED.match(line.strip()))}


def wasm_skips(path: Path = WASM_SKIPS) -> dict[str, str]:
    """The WebAssembly skip list: case name to reason."""
    skips = {}
    for line in path.read_text(encoding="utf-8").splitlines():
        name, _, reason = line.strip().partition(" ")
        if name:
            skips[name] = reason.strip()
    return skips


def is_trusted_reason(reason: str) -> bool:
    return reason.split(" ", 1)[0] == "trusted"


def trusted_mismatch(
    info: list[str], seen: set[str], path: Path = WASM_SKIPS
) -> tuple[list[str], list[str]]:
    """What an x86-64 run finds wrong with the list's `trusted` lines:
    cases that leaned on trusted pointers and are not listed for it, and
    listed cases among `seen` (the cases the run ran) that no longer did."""
    skips = wasm_skips(path)
    trusted = trusted_cases(info)
    unlisted = sorted(name for name in trusted if not is_trusted_reason(skips.get(name, "")))
    stale = sorted(
        name
        for name, reason in skips.items()
        if is_trusted_reason(reason) and name in seen and name not in trusted
    )
    return unlisted, stale


def dead_trusted(seen: set[str], path: Path = WASM_SKIPS) -> list[str]:
    """`trusted` lines naming no case of `seen`: an unfiltered x86-64 run
    sees every case such a line could name, so the case is gone."""
    return sorted(n for n, r in wasm_skips(path).items() if is_trusted_reason(r) and n not in seen)
