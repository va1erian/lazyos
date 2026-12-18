#!/usr/bin/env python3
"""Tests for the shared `TEST:` protocol (`protocol.py`) and the WebAssembly
runner's verdict (`tools/wasm/run.py`): results and skips parse, a stopped
case is a FAIL, and the skip list's `trusted` lines are held to the x86-64
run's `INFO:trusted=` lines.

Run: python tools/test/test_protocol.py
"""

from __future__ import annotations

import importlib.util
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import protocol  # noqa: E402

# tools/wasm/run.py, by path: `run` on sys.path would be tools/test/run.py.
_SPEC = importlib.util.spec_from_file_location("wasm_run", HERE.parent / "wasm" / "run.py")
wasm_run = importlib.util.module_from_spec(_SPEC)
_SPEC.loader.exec_module(wasm_run)


def skip_file(text: str) -> Path:
    handle = tempfile.NamedTemporaryFile("w", suffix=".txt", delete=False, encoding="utf-8")
    handle.write(text)
    handle.close()
    return Path(handle.name)


class Parse(unittest.TestCase):
    def test_results_skips_info_and_the_summary(self):
        payload = protocol.parse_serial(
            "TEST:a:START\nTEST:a:PASS\nTEST:b:FAIL:bad thing\n"
            "TEST:c:SKIP:fork forks\nTEST:d:INFO:trusted=3\nTEST:SUMMARY:PASS=1 FAIL=1\n"
        )
        statuses = [(t["name"], t["status"], t["detail"]) for t in payload["tests"]]
        self.assertEqual(
            statuses, [("a", "pass", ""), ("b", "fail", "bad thing"), ("c", "skip", "fork forks")]
        )
        self.assertEqual(payload["reported"], {"pass": 1, "fail": 1})
        self.assertEqual(protocol.trusted_cases(payload["info"]), {"d"})


class Trusted(unittest.TestCase):
    def test_an_unlisted_trusted_case_is_found_and_a_silent_one_noted(self):
        path = skip_file("a trusted 2 buffers\nb fork forks\nc trusted 1 buffer\n")
        try:
            info = ["TEST:a:INFO:trusted=2", "TEST:b:INFO:trusted=1"]
            unlisted, stale = protocol.trusted_mismatch(info, {"a", "b", "c"}, path)
            # b is listed, but for another reason; c ran and used none.
            self.assertEqual(unlisted, ["b"])
            self.assertEqual(stale, ["c"])
            # A case the run did not reach is not called stale.
            self.assertEqual(protocol.trusted_mismatch(info, {"a", "b"}, path)[1], [])
            self.assertEqual(protocol.dead_trusted({"a"}, path), ["c"])
        finally:
            path.unlink()


class WasmVerdict(unittest.TestCase):
    def test_a_stopped_case_fails_with_its_panic(self):
        text = (
            "TEST:a:INFO:case=0\nTEST:a:START\nTEST:a:PASS\n"
            "TEST:b:INFO:case=1\nTEST:b:START\nLazyOS PANIC: boom\n"
            "WASM:STOPPED:case=1:halted (a panic)\n"
            "TEST:c:INFO:case=2\nTEST:c:START\nTEST:c:PASS\nWASM:END:0:restarts=1\n"
        )
        failed, between = wasm_run.stopped_cases(text)
        self.assertEqual([t["name"] for t in failed], ["b"])
        self.assertIn("boom", failed[0]["detail"])
        self.assertEqual(between, 0)

    def test_a_stop_after_a_pass_or_before_a_start_is_a_problem(self):
        after_pass = (
            "TEST:a:INFO:case=0\nTEST:a:START\nTEST:a:PASS\nWASM:STOPPED:case=0:halted\n"
            "TEST:SUMMARY:PASS=0 FAIL=0\nWASM:END:0:restarts=1\n"
        )
        self.assertTrue(wasm_run.judge(after_pass, filtered=True)[1])
        unstarted = (
            "TEST:a:INFO:case=0\nWASM:STOPPED:case=0:halted\n"
            "TEST:SUMMARY:PASS=0 FAIL=0\nWASM:END:0:restarts=1\n"
        )
        problems = wasm_run.judge(unstarted, filtered=True)[1]
        self.assertTrue(any("no result" in p for p in problems), problems)

    def test_a_run_without_an_end_or_that_stopped_at_boot_is_a_problem(self):
        self.assertTrue(wasm_run.judge("TEST:a:START\nTEST:a:PASS\n", filtered=True)[1])
        self.assertTrue(wasm_run.judge("WASM:END:boot:restarts=0\n", filtered=True)[1])
        ended_early = "TEST:a:START\nTEST:a:PASS\nWASM:END:0:restarts=0\n"
        self.assertTrue(wasm_run.judge(ended_early, True)[1])
        whole = "TEST:a:START\nTEST:a:PASS\nTEST:SUMMARY:PASS=1 FAIL=0\nWASM:END:0:restarts=0\n"
        self.assertEqual(wasm_run.judge(whole, True)[1], [])


if __name__ == "__main__":
    unittest.main()
