#!/usr/bin/env python3
"""Self-test of tools/arch/check_targets.py's verdict on cargo's output (the
checks themselves run in CI's `arch-targets` job)."""

from __future__ import annotations

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import check_targets  # noqa: E402


class Verdict(unittest.TestCase):
    def test_errors_fail_wherever_they_are(self):
        output = (
            "kernel\\src\\mem\\mod.rs:50:5: error[E0432]: unresolved import `x86_64`\n"
            "libs/ext2fs/src/lib.rs:3:1: error: something\n"
            "error: could not compile `kernel` (bin \"kernel\") due to 2 previous errors\n"
        )
        found, dead = check_targets.problems(output, "kernel")
        self.assertEqual(len(found), 2)
        self.assertEqual(dead, 0)

    def test_dead_code_is_counted_not_failed(self):
        output = (
            "kernel\\src\\tty\\pty.rs:90:8: warning: static `PTYS` is never used\n"
            "kernel/src/tty/pty.rs:67:5: warning: fields `index` and `owner` are never read\n"
            "kernel/src/a.rs:1:1: warning: variant `B` is never constructed\n"
        )
        self.assertEqual(check_targets.problems(output, "kernel"), ([], 3))

    def test_another_kernel_warning_fails_and_a_dependency_s_does_not(self):
        output = (
            "kernel\\src\\fs\\mod.rs:78:34: warning: unused import: `vfs_locked`\n"
            "libs/acpi/src/lib.rs:9:9: warning: unused import: `x`\n"
        )
        found, _ = check_targets.problems(output, "kernel")
        self.assertEqual(found, ["kernel\\src\\fs\\mod.rs:78:34: warning: unused import: `vfs_locked`"])

    def test_a_build_switch_in_the_shell_is_not_inherited(self):
        import os

        os.environ["LAZYOS_TESTS"] = "1"
        try:
            env = check_targets.clean_env({"LAZYOS_SMP": "1"})
        finally:
            del os.environ["LAZYOS_TESTS"]
        self.assertNotIn("LAZYOS_TESTS", env)
        self.assertEqual(env["LAZYOS_SMP"], "1")


if __name__ == "__main__":
    unittest.main()
