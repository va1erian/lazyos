#!/usr/bin/env python3
"""Self-test of the latency harness's regression gates: python tools/perf/test_gate.py"""

import argparse
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import gate  # noqa: E402


def args(*argv: str) -> argparse.Namespace:
    parser = argparse.ArgumentParser()
    gate.add_arguments(parser)
    return parser.parse_args(list(argv))


METRICS = {"ipc_rt": {"p50_us": 0.5}, "msg_rt": {"p50_us": 6.0}}


class GateTest(unittest.TestCase):
    def test_no_limits_pass(self):
        self.assertEqual(gate.judge(args(), "whpx", METRICS), 0)

    def test_within_limits_pass(self):
        self.assertEqual(gate.judge(args("--max-ipc-rt-p50-us", "0.6",
                                         "--max-msg-rt-p50-us", "10"), "kvm", METRICS), 0)

    def test_ipc_rt_over_fails(self):
        self.assertEqual(gate.judge(args("--max-ipc-rt-p50-us", "0.4"), "whpx", METRICS), 1)

    def test_msg_rt_over_fails(self):
        self.assertEqual(gate.judge(args("--max-msg-rt-p50-us", "5"), "whpx", METRICS), 1)

    def test_missing_metric_fails(self):
        self.assertEqual(gate.judge(args("--max-ipc-rt-p50-us", "1"), "whpx", {}), 1)

    def test_tcg_is_not_judged(self):
        self.assertEqual(gate.judge(args("--max-ipc-rt-p50-us", "0.1"), "tcg", METRICS), 0)


if __name__ == "__main__":
    unittest.main()
