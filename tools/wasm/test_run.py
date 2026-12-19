#!/usr/bin/env python3
"""Self-test of the WebAssembly suite runner's judge (`run.py`): the
kernel's own count must match the log's when one kernel ran everything,
a whole run needs its floor of passes, and `--run-skipped` names the
listed cases that pass."""

from __future__ import annotations

import os
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from run import MIN_PASS, judge, listed_outcomes, node_fallbacks  # noqa: E402


def suite(passes: int, *, said: tuple[int, int] | None = None, restarts: int = 0,
          extra: tuple[str, ...] = ()) -> str:
    lines = []
    for n in range(passes):
        lines += [f"TEST:case_{n}:INFO:case={n}", f"TEST:case_{n}:START", f"TEST:case_{n}:PASS"]
    lines += list(extra)
    passed, failed = said if said is not None else (passes, 0)
    lines += [f"TEST:SUMMARY:PASS={passed} FAIL={failed}", f"WASM:END:0:restarts={restarts}"]
    return "\n".join(lines)


class RunJudgeTest(unittest.TestCase):
    def test_a_counted_run_passes(self):
        _, problems = judge(suite(3), filtered=True)
        self.assertEqual(problems, [])

    def test_a_kernel_count_that_differs_fails(self):
        _, problems = judge(suite(3, said=(4, 0)), filtered=True)
        self.assertTrue(any("the kernel counted PASS=4" in p for p in problems), problems)

    def test_a_restarted_run_is_not_compared(self):
        # A restarted kernel counts only the cases after its restart.
        _, problems = judge(suite(3, said=(1, 0), restarts=1), filtered=True)
        self.assertEqual(problems, [])

    def test_a_whole_run_below_the_floor_fails(self):
        _, problems = judge(suite(3), filtered=False)
        self.assertTrue(any(f"floor of {MIN_PASS}" in p for p in problems), problems)

    def test_listed_cases_are_named_by_outcome(self):
        extra = (
            "TEST:listed_ok:INFO:case=7", "TEST:listed_ok:INFO:listed=fork forks",
            "TEST:listed_ok:START", "TEST:listed_ok:PASS",
            "TEST:listed_bad:INFO:case=8", "TEST:listed_bad:INFO:listed=disk none",
            "TEST:listed_bad:START", "TEST:listed_bad:FAIL:no disk",
        )
        text = suite(2, said=(3, 1), extra=extra)
        tests, _ = judge(text, filtered=True)
        self.assertEqual(listed_outcomes(text, tests), {"pass": ["listed_ok"], "fail": ["listed_bad"]})

    def test_the_newest_nvm_node_comes_first(self):
        with tempfile.TemporaryDirectory() as home:
            for version in ("v9.11.2", "v24.15.0", "v22.4.1", "v24.2.0"):
                (Path(home) / version).mkdir()
                (Path(home) / version / "node.exe").write_bytes(b"")
            saved = os.environ.pop("NVM_SYMLINK", None)
            try:
                names = [path.parent.name for path in node_fallbacks(Path(home))]
            finally:
                if saved is not None:
                    os.environ["NVM_SYMLINK"] = saved
        self.assertEqual(names, ["v24.15.0", "v24.2.0", "v22.4.1", "v9.11.2"])


if __name__ == "__main__":
    unittest.main()
