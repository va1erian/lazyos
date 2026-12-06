"""The latency harness's regression gates (docs/perf/ipc-regression.md).

`tools/perf/run.py --max-ipc-rt-p50-us X --max-msg-rt-p50-us Y` fails the run
when the in-kernel Messenger round trip (`ipc_rt`) or the cross-process one
(`msg_rt`) has a median over its limit. Both are judged only with hardware
acceleration (KVM or WHPX): TCG numbers are informative and pass.
"""

from __future__ import annotations

import argparse
import sys

#: (metric, option attribute, what it measures)
GATES = (
    ("ipc_rt", "max_ipc_rt_p50_us", "the in-kernel Messenger round trip"),
    ("msg_rt", "max_msg_rt_p50_us", "msgbench's cross-process round trip"),
)


def add_arguments(parser: argparse.ArgumentParser) -> None:
    parser.add_argument("--max-ipc-rt-p50-us", type=float, default=None,
                        help="fail when the in-kernel round trip's median exceeds this "
                             "(about 0.5 us on a quiet WHPX host); kvm or whpx only")
    parser.add_argument("--max-msg-rt-p50-us", type=float, default=None,
                        help="fail when msgbench's median round trip exceeds this (docs/messenger.md "
                             "sets 10); only enforced under kvm or whpx, TCG numbers are informative")


def judge(args: argparse.Namespace, accel: str, metrics: dict) -> int:
    """0 when every requested gate holds (or is not judged), 1 otherwise."""
    failed = 0
    for metric, attribute, what in GATES:
        limit = getattr(args, attribute)
        if limit is None:
            continue
        if accel not in ("kvm", "whpx"):
            print(f"gate: {metric} not judged under {accel} (informative only)")
            continue
        row = metrics.get(metric)
        p50 = row["p50_us"] if row else None
        if p50 is None or p50 > limit:
            print(f"FAIL: {metric} p50 {p50} us is over the {limit} us gate ({what})", file=sys.stderr)
            failed = 1
        else:
            print(f"gate: {metric} p50 {p50} us is within {limit} us")
    return failed
