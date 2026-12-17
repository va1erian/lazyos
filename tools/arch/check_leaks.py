#!/usr/bin/env python3
"""Ratchet the x86-64 leaks: per-file counts may only go down.

docs/arch-abstraction-plan.md section 3.3. The kernel, the services and the
build are being uncoupled from x86-64; everything that knows the CPU belongs
under a directory named for it (`kernel/src/arch/x86_64/`,
`kernel/src/tests/x86_64/`) and everything that knows the board under
`kernel/src/platform/pc/`. This lint is the progress bar of that work: a new
file with a leak fails, a file whose count rises fails, and a file that
improves must lower its entry (`--update-baseline`), so saved headroom cannot
be spent on a new leak. Stage A9 brings the baseline to zero and deletes it.

A hit, in a Rust file of `kernel/`, `user/` or `libs/` outside those
directories, is one of:

    crate     use x86_64::..; x86_64::instructions::..   the `x86_64` crate
    corearch  core::arch::x86_64, core::arch::asm        CPU intrinsics
    asm       asm!(..), global_asm!(..), naked_asm!(..)  inline assembly
    backend   arch::x86_64::.., platform::pc::..         a backend's own path
    facade    arch::msr, platform::pit, arch::{gdt, ..}  a backend module
              reached through the facade (kernel only; facade.py lists the
              seams it leaves alone)
    register  frame.rax, regs.rip, ctx.rflags, .cr3      x86 register fields
    abiregs   UserRegisters, .abi_registers()            a user context's
              registers by name, which only the backend and the ABI
              backends may take (`arch::trap::UserRegisters`, stage A8)
    page      !0xfff anywhere; 0xfff, << 12, 4096 or     a literal page size
              0x1000 on a line that names a page, an     in address arithmetic
              address, a pointer or an offset

and, in those files and in the build's own (`tools/`, `build_support/`,
`build.rs`):

    triple    x86_64-unknown-none, qemu-system-x86_64    a target or tool name

A personality's ABI backend (`kernel/src/process/<personality>/abi/<cpu>/`)
holds that CPU's ABI (syscall numbers, structure and signal-frame layouts,
register names in them) but not its instructions, so only `crate`,
`corearch` and `asm` apply there; what it needs from the CPU comes through
the `arch` facade.

Not hits: a `1 << 12` flag or a `0xfff` field mask on a line that names no
address, the build machine's own triple (`x86_64-pc-windows-msvc`),
comments, a line that ends with `// arch-ok: <why>` (a 4096-byte
buffer that is not a page), `vendor/` and `target/`, the lint itself, and the
two target tables stage A8 introduces (`build_support/target.rs`,
`tools/lazyos_target.py`). The `page` rule is a heuristic: it will not see a
page size spelled another way, which is what the `null` backend of A9 is for.
"""

from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
from pathlib import Path

import facade

ROOT = Path(__file__).resolve().parents[2]
BASELINE = Path(__file__).with_name("leak_baseline.json")

# Names no other kernel item uses, so a bare call after a `use`, a glob or
# an alias (`use crate::arch::aspace as backend`) is a hit as well.
USERCOPY = r"(?:load_user|store_user|copy_user_in|copy_user_out|borrow_user(?:_mut)?)"
# Who may name them: `user_ptr`, which calls them, and the `null` backend
# (stage A9), which defines them as every backend does (the x86-64 one is
# under `x86_64/`, which no rule scans).
USERCOPY_OWNERS = frozenset({"kernel/src/user_ptr.rs", "kernel/src/arch/null/aspace.rs"})
REGISTERS = (
    "rax|rbx|rcx|rdx|rsi|rdi|rbp|rsp|rip|rflags|eflags|r8|r9|r1[0-5]|cr2|cr3|cr4|fs_base|gs_base"
)
ADDRESS_WORDS = re.compile(r"(?i)page|addr|virt|phys|frame|align|offset|ptr|\b[vp]a\b")

# Rust rules: (name, pattern, extra condition on the line or None).
RUST_RULES = (
    ("crate", re.compile(r"(?<![\w:])x86_64::|\buse\s+x86_64\b|\bextern\s+crate\s+x86_64\b"), None),
    ("corearch", re.compile(r"\bcore::arch::(?:x86_64|x86|asm|global_asm|naked_asm)\b"), None),
    ("asm", re.compile(r"(?<![\w:])(?:global_asm|naked_asm|asm)!\s*[({\[]"), None),
    ("backend", re.compile(r"(?<!core::)\barch::x86_64::|\bplatform::pc::"), None),
    # The raw page-table entry layout (bits, encode/decode) behind the
    # address-space seam: outside the backend, a leaf is `mem::aspace::Leaf`.
    ("backend", re.compile(r"\barch::aspace::(?:entry\b|read\b|leaf_slot_for_test\b|root_for_test\b)"), None),
    # The raw user-memory accessors behind S6: only `user_ptr`, which checks
    # the range first, may call them (`USERCOPY_OWNERS`).
    ("usercopy", re.compile(r"(?<![\w])%s\b" % USERCOPY), None),
    ("register", re.compile(r"\.(?:%s)\b(?!\s*\()" % REGISTERS), None),
    # A context's registers by name (`arch::trap::UserRegisters`): an ABI
    # backend lays them out in a frame; neutral code uses the accessors.
    ("abiregs", re.compile(r"\b(?:UserRegisters|abi_registers|from_abi_registers)\b"), None),
    ("page", re.compile(r"(?i)!\s*0xfff\b"), None),
    ("page", re.compile(r"(?i)(?<![!\w])(?<!! )0xfff\b|(?<!\b1 )(?:<<|>>)\s*12\b"), ADDRESS_WORDS),
    ("page", re.compile(r"\b(?:4096|0x1000)\b(?!_)"), ADDRESS_WORDS),
)
# A target or emulator name. The build machine's own triple is not one.
TRIPLE = re.compile(r"\bx86_64-(?!pc-windows|apple)[a-z0-9_]+-[a-z0-9_-]+|\bqemu-system-x86_64\b")

RUST_TREES = ("kernel/", "user/", "libs/")
BUILD_TREES = ("tools/", "build_support/")
BUILD_FILES = {"build.rs"}
# Where the CPU and the board may be named.
BACKEND_DIRS = ("/x86_64/", "/platform/pc/")
# A personality's ABI backend: the CPU's ABI, never its instructions.
ABI_DIR = re.compile(r"^kernel/src/process/[^/]+/abi/(?:x86_64|aarch64|riscv64)(?:/|\.rs$)")
ABI_RULES = ("crate", "corearch", "asm", "backend", "usercopy")
EXCLUDED_PARTS = ("vendor/", "/target/", "/examples/")
EXEMPT = {
    "build_support/target.rs",
    "tools/lazyos_target.py",
}
EXEMPT_PREFIXES = ("tools/arch/",)
OPT_OUT = "arch-ok:"


def tracked_files(root: Path) -> list[str]:
    """The repo's `.rs` and `.py` files, relative paths. Outside a git repo
    (a test's temp tree) the directory is walked instead."""
    out = subprocess.run(
        ["git", "ls-files", "--cached", "--others", "--exclude-standard", "*.rs", "*.py"],
        cwd=root, capture_output=True, text=True,
    )
    if out.returncode == 0:
        return [line for line in out.stdout.splitlines() if line]
    return [
        path.relative_to(root).as_posix()
        for path in sorted(root.rglob("*"))
        if path.suffix in (".rs", ".py") and ".git" not in path.parts
    ]


def kind(path: str) -> str | None:
    """`"rust"` for a scanned kernel, service or library source, `"abi"` for
    a personality's ABI backend, `"build"` for a scanned build file, `None`
    for everything else."""
    if path in EXEMPT or path.startswith(EXEMPT_PREFIXES):
        return None
    if any(part in path for part in EXCLUDED_PARTS):
        return None
    if path.startswith(RUST_TREES) and path.endswith(".rs"):
        if ABI_DIR.match(path):
            return "abi"
        if any(part in f"/{path}" for part in BACKEND_DIRS) or path.endswith("/x86_64.rs"):
            return None
        return "rust"
    if path.startswith(BUILD_TREES) or path in BUILD_FILES:
        return "build"
    return None


def code_of(line: str, comment: str) -> str:
    """`line` without its trailing comment. A `//` inside a string literal
    (a URL) is rare enough in scanned code to cost nothing: it only hides the
    rest of that line."""
    stripped = line.lstrip()
    if stripped.startswith(comment):
        return ""
    at = line.find(" " + comment)
    return line if at < 0 else line[:at]


def scan_text(
    text: str, file_kind: str, python: bool = False, through_facade: bool = False
) -> list[tuple[int, str]]:
    """`(line number, rule)` for every leak in one file's text;
    `through_facade` adds the `facade` rule (kernel sources)."""
    hits = []
    comment = "#" if python else "//"
    scanner = facade.Scanner() if through_facade and file_kind in ("rust", "abi") else None
    for number, line in enumerate(text.splitlines(), 1):
        code = code_of(line, comment)
        if OPT_OUT in line:
            # Opted out, but a `use` group it opens or closes still moves
            # the facade scanner on.
            if scanner is not None:
                scanner.line(code)
            continue
        if not code.strip():
            continue
        if scanner is not None:
            hits.extend((number, "facade") for _ in range(scanner.line(code)))
        if file_kind != "abi":
            hits.extend((number, "triple") for _ in TRIPLE.finditer(code))
        if file_kind == "build":
            continue
        for name, pattern, condition in RUST_RULES:
            if file_kind == "abi" and name not in ABI_RULES:
                continue
            if condition is not None and not condition.search(code):
                continue
            hits.extend((number, name) for _ in pattern.finditer(code))
    return hits


def scan(root: Path) -> dict[str, list[tuple[int, str]]]:
    result: dict[str, list[tuple[int, str]]] = {}
    for path in tracked_files(root):
        file_kind = kind(path)
        file = root / path
        if file_kind is None or not file.is_file():
            continue
        text = file.read_text(encoding="utf-8", errors="replace")
        hits = scan_text(
            text,
            file_kind,
            python=path.endswith(".py"),
            through_facade=path.startswith("kernel/"),
        )
        if path in USERCOPY_OWNERS:
            hits = [hit for hit in hits if hit[1] != "usercopy"]
        if hits:
            result[path] = hits
    return result


def ratchet(found: dict[str, list], baseline: dict[str, int]) -> list[str]:
    """What is wrong with the counts against the saved baseline: a file with
    more hits than it had (or any hit in a file with none), and a file with
    fewer that left its entry too high."""
    problems = []
    for path in sorted(set(found) | set(baseline)):
        now, was = len(found.get(path, [])), baseline.get(path, 0)
        if now > was:
            problems.append(
                f"{path}: {now} x86-64 leak(s), baseline {was}: CPU code goes under "
                f"`arch/x86_64/`, board code under `platform/pc/` (`-v` lists the lines)"
            )
        elif now < was:
            problems.append(
                f"{path}: {now} x86-64 leak(s), baseline {was}: lower it with "
                f"`python tools/arch/check_leaks.py --update-baseline`"
            )
    return problems


def by_rule(found: dict[str, list[tuple[int, str]]]) -> dict[str, int]:
    totals: dict[str, int] = {}
    for hits in found.values():
        for _, rule in hits:
            totals[rule] = totals.get(rule, 0) + 1
    return totals


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument(
        "--ratchet",
        action="store_true",
        help=f"fail when a file has more leaks than {BASELINE.name} (or fewer: lower it)",
    )
    parser.add_argument(
        "--update-baseline", action="store_true", help=f"rewrite {BASELINE.name} from the tree"
    )
    parser.add_argument("--baseline", type=Path, default=BASELINE, help=argparse.SUPPRESS)
    parser.add_argument("--root", type=Path, default=ROOT)
    parser.add_argument("--summary", action="store_true", help="print totals only, not every file")
    parser.add_argument("--verbose", "-v", action="store_true", help="list every hit line")
    args = parser.parse_args(argv)

    found = scan(args.root)
    if not args.summary:
        for path in sorted(found, key=lambda p: (-len(found[p]), p)):
            print(f"{len(found[path]):4d}  {path}")
            if args.verbose:
                for line, rule in found[path]:
                    print(f"        {line}: {rule}")
    total = sum(len(hits) for hits in found.values())
    rules = ", ".join(f"{rule} {count}" for rule, count in sorted(by_rule(found).items()))
    print(f"{total:4d}  total, {len(found)} files ({rules})")

    if args.update_baseline:
        counts = {path: len(found[path]) for path in sorted(found)}
        args.baseline.write_text(json.dumps(counts, indent=1) + "\n", encoding="utf-8")
        print(f"wrote {args.baseline.name}: {total} leaks in {len(counts)} files")
        return 0
    if args.ratchet:
        saved = (
            json.loads(args.baseline.read_text(encoding="utf-8")) if args.baseline.is_file() else {}
        )
        problems = ratchet(found, saved)
        for problem in problems:
            print(f"RATCHET  {problem}", file=sys.stderr)
        if problems:
            print(
                "check_leaks: keep x86-64 behind the seams (docs/arch-abstraction-plan.md)",
                file=sys.stderr,
            )
            return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
