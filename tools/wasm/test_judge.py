#!/usr/bin/env python3
"""Self-test of the WebAssembly boot's judge (`judge.py`): a good boot
passes, and each way a boot can look good without being so fails."""

from __future__ import annotations

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from judge import MILESTONES, SERVICES, expected, judge  # noqa: E402

END = "WASM:BOOT:END:seen:threads=6:peak=7"


def boot(*lines: str, end: str | None = END) -> str:
    ready = [f"INIT:READY name={service} ticks={10 + i}" for i, service in enumerate(SERVICES)]
    reached = [f"{milestone} feeds=2" for milestone in MILESTONES]
    return "\n".join(
        ["LazyOS: spawned init as task 1", *ready, *reached, *lines] + ([end] if end else [])
    )


class JudgeTest(unittest.TestCase):
    def test_a_good_boot_passes(self):
        ready, problems = judge(boot())
        self.assertEqual(problems, [])
        self.assertEqual(sorted(ready), sorted(SERVICES))
        self.assertEqual(ready["keyd"], 11)

    def test_crlf_and_noise_are_fine(self):
        text = boot("init: spawnv /system/bin/healthd failed: errno 2").replace("\n", "\r\n")
        self.assertEqual(judge(text)[1], [])

    def test_a_late_service_fails_even_with_its_line(self):
        _, problems = judge(boot("INIT:READY:LATE name=logd"))
        self.assertTrue(any("logd never announced" in p for p in problems), problems)

    def test_a_late_line_alone_is_not_ready(self):
        text = boot().replace("INIT:READY name=confd ticks=12", "INIT:READY:LATE name=confd")
        _, problems = judge(text)
        self.assertIn("no `INIT:READY name=confd` line", problems)

    def test_a_missing_service_fails(self):
        text = boot().replace("INIT:READY name=accountsd ticks=13\n", "")
        self.assertIn("no `INIT:READY name=accountsd` line", judge(text)[1])

    def test_a_ready_line_inside_other_text_does_not_count(self):
        text = boot().replace(
            "INIT:READY name=keyd ticks=11", "echo INIT:READY name=keyd ticks=11"
        )
        self.assertIn("no `INIT:READY name=keyd` line", judge(text)[1])

    def test_a_panic_or_trap_fails(self):
        for line in (
            "LazyOS PANIC: panicked at kernel/src/x.rs:1:1: boom",
            "WASM:BOOT:TRAP:RuntimeError: unreachable",
            "PROC:WASM:FAIL:task=3 program trapped",
            "PROC:WASM:FAIL:task=3 module did not instantiate",
            "PROC:WASM:FAIL:task=4 cannot resume at another place",
            "wasm: the program did not instantiate: CompileError: bad",
            "wasm: trap: unreachable",
            "INIT:spawn part wasm: trap: unreachable",
            "INIT:spawn part wasm: the program did not instantiate: CompileError: bad",
            "PROC:WASM:FAIL:task=5 has no program to start (a fork or a thread)",
        ):
            self.assertTrue(judge(boot(line))[1], line)

    def test_a_buffer_that_could_not_map_fails(self):
        line = "map_page_in 0x7f8000000000 failed: NoFrames"
        self.assertTrue(judge(boot(line))[1], line)

    def test_a_central_retry_that_recovers_passes(self):
        retry = "LOGD:CENTRAL:RETRY subscribe failed: the Messenger request is malformed"
        text = boot().replace("LOGD:CENTRAL:READY", f"{retry}\nLOGD:CENTRAL:READY")
        self.assertEqual(judge(text)[1], [])
        # One that never recovers misses the milestone.
        text = boot().replace("LOGD:CENTRAL:READY feeds=2", retry)
        self.assertTrue(any("LOGD:CENTRAL:READY" in p for p in judge(text)[1]))

    def test_logd_central_subscriptions_must_stand(self):
        text = boot().replace("LOGD:CENTRAL:READY feeds=2\n", "")
        _, problems = judge(text)
        self.assertTrue(any("LOGD:CENTRAL:READY" in p for p in problems), problems)
        # Only at the start of a line.
        text = boot().replace("LOGD:CENTRAL:READY", "echo LOGD:CENTRAL:READY")
        self.assertTrue(judge(text)[1])

    def test_the_wasi_fixture_must_pass(self):
        for milestone in (
            "INIT:WASI:SPAWN:PASS",
            "WASI:STDCHECK:PASS",
            "INIT:WASI:THREADS:PASS",
            "WASI:THREADCHECK:PASS",
        ):
            text = boot().replace(f"{milestone} feeds=2\n", "")
            problems = judge(text)[1]
            self.assertTrue(any(milestone in p for p in problems), problems)

    def test_a_failed_wasi_step_or_spawn_fails(self):
        for line in (
            "WASI:STDCHECK:FAIL:files create Permission denied",
            "INIT:WASI:SPAWN:FAIL errno=-2 stdcheck was refused",
            "WASI:THREADCHECK:FAIL:mutex total 7999",
            "INIT:WASI:THREADS:FAIL errno=-11 threadcheck was refused",
            "INIT:WASI:APP:FAIL errno=-13 the app was refused",
            "PROC:WASI:FAIL:task=9 preopen not opened errno=44 path=/tmp",
            "wasm: the program did not compile: CompileError",
        ):
            problems = judge(boot(line))[1]
            self.assertTrue(any("stopped" in p for p in problems), (line, problems))

    def test_a_volume_without_the_app_passes(self):
        self.assertEqual(judge(boot("INIT:WASI:APP:NONE this volume carries no app"))[1], [])

    def test_the_run_must_end_by_seeing_everything(self):
        self.assertTrue(judge(boot(end=None))[1])
        self.assertTrue(judge(boot(end="WASM:BOOT:END:timeout:threads=6:peak=7"))[1])
        self.assertTrue(judge(boot(end="WASM:BOOT:END:exit=2:threads=1:peak=1"))[1])

    def test_the_runner_waits_for_each_service(self):
        self.assertEqual(len(expected()), len(SERVICES) + len(MILESTONES))
        self.assertEqual(expected()[len(SERVICES):], list(MILESTONES))
        for text, service in zip(expected(), SERVICES):
            self.assertEqual(text, f"INIT:READY name={service} ticks=")
            # The late line never satisfies the runner's wait.
            self.assertNotIn(text, f"INIT:READY:LATE name={service}")


if __name__ == "__main__":
    unittest.main()
