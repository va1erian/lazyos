#!/usr/bin/env python3
"""Self-test of tools/sync/check_polls.py: the scan finds what it should,
ignores what it should, and `--ratchet` fails when it should."""

from __future__ import annotations

import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import check_polls  # noqa: E402


class Scan(unittest.TestCase):
    def lines(self, source: str) -> list[int]:
        return check_polls.scan_text(source)

    def test_every_poll_form_is_found(self):
        source = "\n".join(
            [
                "const POLL_TICKS: u64 = 25;",
                "pub(crate) const LINK_POLL_TICKS: u64 = 50;",
                "const POLL_MS: u32 = 10;",
                "const ACCEPT_POLL_MILLIS: u64 = 50;",
                "const POLL_NS: u64 = 250_000_000;",
                "let m = endpoint.recv(&mut buf, Deadline::Poll)?;",
                "let ready = wait::wait_any(&endpoints[..n], 0, Some(t));",
            ]
        )
        self.assertEqual(self.lines(source), [1, 2, 3, 4, 5, 6, 7])

    def test_comments_and_other_constants_are_not_hits(self):
        source = "\n".join(
            [
                "/// Replaces the old POLL_TICKS throttle and `wait_any(`.",
                "// recv(.., Deadline::Poll) used to run here.",
                "const RETRY_TICKS: u64 = 100;",
                "const POLL_HINT: u64 = 1;",
                "fn poll(&mut self) -> bool { true }",
            ]
        )
        self.assertEqual(self.lines(source), [])

    def test_a_hit_after_a_comment_keeps_its_line(self):
        self.assertEqual(self.lines("// one\n// two\nconst POLL_MS: u64 = 5;"), [3])


class InScope(unittest.TestCase):
    def test_services_apps_and_libraries_are_scanned(self):
        for path in ("user/src/bin/eject.rs", "xui-app/src/shell/theme.rs",
                     "lazyrad-os/src/playdev.rs", "libs/rhai-lazy/src/msg/runloop.rs"):
            self.assertTrue(check_polls.in_scope(path), path)

    def test_the_primitives_the_kernel_and_tests_are_not(self):
        for path in ("libs/messenger/src/client/connection.rs",
                     "libs/lazyos-sys/src/msg/mod.rs",
                     "libs/generated/src/lib.rs",
                     "kernel/src/ipc/waitset.rs",
                     "xui-app/src/fabric/subscribe/lifecycle_tests.rs",
                     "xui-app/src/fabric/subscribe/test_fake.rs",
                     "libs/ext2fs/src/tests/cache.rs",
                     "vendor/foo/src/lib.rs"):
            self.assertFalse(check_polls.in_scope(path), path)


class Ratchet(unittest.TestCase):
    def test_a_new_file_with_a_poll_fails(self):
        problems = check_polls.ratchet({"new.rs": [3]}, {})
        self.assertEqual(len(problems), 1)
        self.assertIn("new.rs: 1 timer poll(s), baseline 0", problems[0])

    def test_a_grown_file_fails_and_a_shrinking_one_must_lower_its_entry(self):
        self.assertIn("baseline 2", check_polls.ratchet({"a.rs": [1, 2, 3]}, {"a.rs": 2})[0])
        self.assertIn("--update-baseline", check_polls.ratchet({"a.rs": [1]}, {"a.rs": 2})[0])

    def test_an_unchanged_file_passes(self):
        self.assertEqual(check_polls.ratchet({"a.rs": [1, 2]}, {"a.rs": 2}), [])


class EndToEnd(unittest.TestCase):
    def run_lint(self, root: Path, baseline: Path, *flags: str) -> subprocess.CompletedProcess:
        return subprocess.run(  # noqa: S603 (fixed argv, no shell)
            [sys.executable, str(HERE / "check_polls.py"), *flags,
             "--root", str(root), "--baseline", str(baseline)],
            capture_output=True, text=True,
        )

    def test_the_ratchet_judges_a_tree(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            source = root / "user" / "src" / "a.rs"
            source.parent.mkdir(parents=True)
            source.write_text("const POLL_TICKS: u64 = 2;\n", encoding="utf-8")
            baseline = root / "baseline.json"
            self.assertEqual(self.run_lint(root, baseline, "--update-baseline").returncode, 0)
            self.assertEqual(json.loads(baseline.read_text(encoding="utf-8")),
                             {"user/src/a.rs": 1})
            source.write_text("const POLL_TICKS: u64 = 2;\nconst POLL_MS: u64 = 3;\n",
                              encoding="utf-8")
            self.assertEqual(self.run_lint(root, baseline, "--ratchet").returncode, 1)
            source.write_text("const RETRY_TICKS: u64 = 2;\n", encoding="utf-8")
            lowered = self.run_lint(root, baseline, "--ratchet")
            self.assertEqual(lowered.returncode, 1)
            self.assertIn("--update-baseline", lowered.stderr)
            self.run_lint(root, baseline, "--update-baseline")
            self.assertEqual(self.run_lint(root, baseline, "--ratchet").returncode, 0)


if __name__ == "__main__":
    unittest.main()
