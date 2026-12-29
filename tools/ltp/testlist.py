"""Which tests a staged LTP tree holds: names, commands, and what is missing."""

from __future__ import annotations

from pathlib import Path

SYSCALLS = "syscalls"
POSIX = "posix"
_POSIX_DIR = "testcases/open_posix_testsuite"
_SUFFIX = ".run-test"


def excluded(text: str) -> dict[str, str]:
    """`exclude.tsv` as `{program: reason}` (a source's program is its stem)."""
    out = {}
    for line in text.splitlines():
        if line.strip() and not line.startswith("#"):
            path, _, reason = line.partition("\t")
            out[Path(path).stem] = reason.strip()
    return out


def parse_runtest(text: str) -> list[tuple[str, str]]:
    """`runtest/syscalls`: `(name, command)` per test."""
    out = []
    for line in text.splitlines():
        name, *command = line.split() or [""]
        if name and not name.startswith("#"):
            out.append((name, " ".join(command)))
    return out


def collect(stage: Path, reasons: dict[str, str]
            ) -> tuple[list[tuple[str, str]], list[tuple[str, str]]]:
    """`(tests, not built)`: `(name, command)` and `(name, reason)` pairs.

    A command names its program relative to the LTP root when it has a slash,
    else as a file of `testcases/bin`."""
    tests, missing = [], []
    for name, command in parse_runtest((stage / "runtest" / SYSCALLS).read_text("utf-8")):
        program = command.split()[0] if command else name
        if (stage / "testcases" / "bin" / program).is_file():
            tests.append((f"{SYSCALLS}/{name}", command or name))
        else:
            missing.append((f"{SYSCALLS}/{name}", reasons.get(program, f"{program} is not built")))
    root = stage / _POSIX_DIR
    for path in sorted(root.rglob(f"*{_SUFFIX}")):
        relative = path.relative_to(root).as_posix()
        name = relative.removesuffix(_SUFFIX).removeprefix("conformance/interfaces/")
        tests.append((f"{POSIX}/{name}", f"{_POSIX_DIR}/{relative}"))
    return tests, missing
