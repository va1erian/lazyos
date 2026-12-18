#!/usr/bin/env python3
"""Self-test of tools/arch/check_targets.py's verdict on cargo's output (the
checks themselves run in CI's `arch-targets` job)."""

from __future__ import annotations

import json
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import check_targets  # noqa: E402


def message(file: str, level: str, text: str, code: str = "") -> str:
    """One `--message-format json-diagnostic-short` line."""
    return json.dumps({
        "reason": "compiler-message",
        "message": {
            "level": level,
            "message": text,
            "code": {"code": code} if code else None,
            "spans": [{"file_name": file, "is_primary": True}],
            "rendered": f"{file}:1:1: {level}: {text}\n",
        },
    })


def output(*lines: str) -> str:
    return "\n".join(lines) + "\n"


class Verdict(unittest.TestCase):
    def test_errors_fail_wherever_they_are(self):
        out = output(
            message("kernel\\src\\mem\\mod.rs", "error", "unresolved import `x86_64`", "E0432"),
            message("libs/ext2fs/src/lib.rs", "error", "something"),
            "error: could not compile `kernel` (bin \"kernel\") due to 2 previous errors",
        )
        found, dead = check_targets.problems(out, "kernel")
        self.assertEqual(len(found), 2)
        self.assertEqual(dead, 0)

    def test_dead_code_is_counted_not_failed(self):
        out = output(
            message("kernel\\src\\tty\\pty.rs", "warning", "static `PTYS` is never used", "dead_code"),
            message("kernel/src/tty/pty.rs", "warning", "fields `index` and `owner` are never read",
                    "dead_code"),
            message("kernel/src/a.rs", "warning", "variant `B` is never constructed", "dead_code"),
        )
        self.assertEqual(check_targets.problems(out, "kernel"), ([], 3))

    def test_an_unused_assignment_is_not_dead_code(self):
        # It says "never read" too: the lint code tells them apart.
        out = output(message("kernel/src/a.rs", "warning", "value assigned to `x` is never read",
                             "unused_assignments"))
        found, dead = check_targets.problems(out, "kernel")
        self.assertEqual((len(found), dead), (1, 0))
        self.assertIn("never read", found[0])

    def test_another_kernel_warning_fails_and_a_dependency_s_does_not(self):
        out = output(
            message("kernel\\src\\fs\\mod.rs", "warning", "unused import: `vfs_locked`", "unused_imports"),
            message("libs/acpi/src/lib.rs", "warning", "unused import: `x`", "unused_imports"),
        )
        found, _ = check_targets.problems(out, "kernel")
        self.assertEqual(found, ["kernel\\src\\fs\\mod.rs:1:1: warning: unused import: `vfs_locked`"])

    def test_the_suite_s_build_fails_on_errors_only(self):
        out = output(
            message("kernel\\src\\tests\\a.rs", "warning", "unused import: `vec`", "unused_imports"),
            message("kernel\\src\\tests\\b.rs", "error", "cannot find function `raw_entry` in this scope",
                    "E0425"),
        )
        found, _ = check_targets.problems(out, "kernel", errors_only=True)
        self.assertEqual(len(found), 1)
        self.assertIn("raw_entry", found[0])
        self.assertIn("tests", check_targets.ERRORS_ONLY)
        self.assertEqual(check_targets.KERNEL_CONFIGS["tests"], {"LAZYOS_TESTS": "1"})

    def test_a_build_switch_in_the_shell_is_not_inherited(self):
        import os

        os.environ["LAZYOS_TESTS"] = "1"
        try:
            env = check_targets.clean_env({"LAZYOS_SMP": "1"})
        finally:
            del os.environ["LAZYOS_TESTS"]
        self.assertNotIn("LAZYOS_TESTS", env)
        self.assertEqual(env["LAZYOS_SMP"], "1")

    def test_wide_casts_count_neutral_places_once(self):
        import json

        def line(path, row, text, code="clippy::cast_possible_truncation"):
            span = {"file_name": path, "line_start": row, "column_start": 5, "is_primary": True}
            message = {"code": {"code": code}, "message": text, "spans": [span]}
            return json.dumps({"reason": "compiler-message", "message": message})

        wide = "casting `u64` to `usize` may truncate the value on targets with 32-bit wide pointers"
        output = "\n".join([
            line("kernel\\src\\fs\\a.rs", 3, wide),
            line("kernel/src/fs/a.rs", 3, wide),  # the same place twice
            line("kernel/src/fs/a.rs", 4, wide.replace("u64", "i64")),
            line("kernel/src/arch/x86_64/b.rs", 1, wide),  # a backend
            line("kernel/src/arch/wasm/aspace.rs", 2, wide),  # the WebAssembly one
            line("kernel/src/platform/web/handoff.rs", 2, wide),
            line("libs/ext2fs/src/c.rs", 1, wide),  # not the kernel
            line("kernel/src/fs/a.rs", 9, "casting `usize` to `u32` may truncate the value"),
            line("kernel/src/fs/a.rs", 10, wide, code="clippy::cast_possible_wrap"),
            "Compiling kernel",
        ])
        self.assertEqual(check_targets.wide_casts(output), 2)


if __name__ == "__main__":
    unittest.main()
