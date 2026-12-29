#!/usr/bin/env python3
"""Tests for the host side of tools/ltp (no compiler, no QEMU).

    python tools/ltp/test_ltp.py
"""

from __future__ import annotations

import sys
import tempfile
import threading
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import build  # noqa: E402
import guest  # noqa: E402
import judge  # noqa: E402
import run  # noqa: E402
import runcfg  # noqa: E402
import testlist  # noqa: E402
from judge import Result  # noqa: E402

LOG = """\
LTP:READY
LTP:BEGIN:1:syscalls/abort01
LTP:END:1:syscalls/abort01:rc=0:sig=0:timeout=0:ms=12
LTP:BEGIN:2:syscalls/accept01
LTP:LOG:2:tst_test.c:9: TWARN: old
LTP:LOG:2:/build/x/accept01.c:91: TFAIL: at 0xdeadbeef00 in LTP_accAbCdEf
LTP:LOG:2:second line
LTP:END:2:syscalls/accept01:rc=1:sig=0:timeout=0:ms=30
user: task 9 killed by something
LTP:BEGIN:3:syscalls/alarm01
"""


class StatusTest(unittest.TestCase):
    def test_ltp_exit_bits(self):
        for rc, status in ((0, "PASS"), (1, "FAIL"), (2, "BROK"), (3, "BROK"), (4, "WARN"),
                           (5, "FAIL"), (32, "CONF"), (36, "CONF"), (127, "NOEXEC"), (64, "BROK")):
            self.assertEqual(judge.status_of("syscalls/x", rc, 0, False), status, rc)

    def test_posix_exit_codes(self):
        for rc, status in ((0, "PASS"), (1, "FAIL"), (2, "BROK"), (4, "CONF"), (5, "CONF")):
            self.assertEqual(judge.status_of("posix/x", rc, 0, False), status, rc)

    def test_limit_and_signal_come_first(self):
        self.assertEqual(judge.status_of("syscalls/x", -1, 9, True), "TIMEOUT")
        self.assertEqual(judge.status_of("syscalls/x", -1, 11, False), "SIGNAL")


class ParseTest(unittest.TestCase):
    def test_results_notes_and_the_running_test(self):
        boot = judge.parse(LOG)
        self.assertTrue(boot.ready)
        self.assertFalse(boot.done)
        self.assertEqual(boot.results[1], Result("PASS", "", 12))
        self.assertEqual(boot.results[2],
                         Result("FAIL", "accept01.c:91: TFAIL: at 0x.. in LTP_acc..", 30))
        self.assertEqual(boot.running, 3)

    def test_done_stuck_panic_and_error(self):
        self.assertTrue(judge.parse("LTP:DONE\n").done)
        self.assertTrue(judge.parse("LTP:STUCK:3:syscalls/alarm01\n").stuck)
        self.assertEqual(judge.parse("LazyOS PANIC: oops\n").panic, "oops")
        self.assertEqual(judge.parse("LTP:ERROR:no list\n").error, "no list")

    def test_a_half_written_end_line_is_not_a_result(self):
        boot = judge.parse("LTP:BEGIN:1:syscalls/a\nLTP:END:1:syscalls/a:rc=0:si")
        self.assertEqual((boot.results, boot.running), ({}, 1))

    def test_kernel_chatter_is_no_progress(self):
        self.assertEqual(judge.parse(LOG).progress(),
                         judge.parse(LOG + "mem: reaped task 2\n").progress())
        self.assertNotEqual(judge.parse(LOG).progress(), judge.parse("LTP:READY\n").progress())

    def test_why_a_guest_did_not_finish(self):
        self.assertEqual(guest.missing_result(judge.Boot(panic="oops"), False),
                         Result("CRASH", "oops"))
        self.assertEqual(guest.missing_result(judge.Boot(stuck=True), False).status, "HANG")
        self.assertEqual(guest.missing_result(judge.Boot(), True).status, "HANG")
        self.assertEqual(guest.missing_result(judge.Boot(), False).status, "CRASH")


    def test_neighbours_go_to_different_boots(self):
        self.assertEqual(guest.spread([1, 2, 3, 4, 5], 2), [[1, 4], [2, 5], [3]])
        self.assertEqual(guest.spread([7], 100), [[7]])


class CompareTest(unittest.TestCase):
    expected = {"s/a": Result("PASS"), "s/b": Result("FAIL", "old"), "s/c": Result("FLAKY", "why"),
                "s/d": Result("PASS"), "s/e": Result("HANG")}

    def test_regressions(self):
        actual = {"s/a": Result("FAIL"), "s/b": Result("BROK"), "s/c": Result("CRASH"),
                  "s/e": Result("HANG"), "s/new": Result("FAIL")}
        self.assertEqual(judge.regressions(self.expected, actual), ["s/a"])

    def test_the_kernel_going_down_is_always_new_damage(self):
        actual = {"s/b": Result("CRASH"), "s/new": Result("HANG")}
        self.assertEqual(judge.regressions(self.expected, actual), ["s/b", "s/new"])

    def test_a_test_that_is_no_longer_built_is_noticed(self):
        expected = self.expected | {"s/f": Result("NOTBUILT")}
        self.assertEqual(judge.absent(expected, ["s/a", "s/b", "s/c", "s/e"]), ["s/d"])

    def test_improvements(self):
        actual = {name: Result("PASS") for name in self.expected}
        self.assertEqual(judge.improvements(self.expected, actual), ["s/b", "s/e"])

    def test_update_keeps_flaky_and_unchanged_notes(self):
        actual = {"s/a": Result("FAIL", "n"), "s/b": Result("FAIL", "new"), "s/c": Result("PASS")}
        after = judge.updated(self.expected, actual)
        self.assertEqual(after["s/a"], Result("FAIL", "n"))
        self.assertEqual(after["s/b"].note, "old")
        self.assertEqual(after["s/c"].status, "FLAKY")
        self.assertEqual(after["s/d"].status, "PASS")

    def test_dump_and_load_round_trip(self):
        self.assertEqual(judge.load(judge.dump(self.expected, "# head\n")), self.expected)
        for bad in ("s/a\tNOPE\n", "s/a\tPASS\ns/a\tPASS\n"):
            with self.assertRaises(ValueError):
                judge.load(bad)

    def test_the_report_names_a_new_kernel_failure(self):
        results = {"s/new": Result("CRASH", "oops")}
        self.assertIn("`s/new`: new -> CRASH oops", run.report(run.Outcome(results, ["s/new"]), [], {}))


class FakeWorker(guest.Worker):
    """A worker whose boots are read from `boots` instead of run."""

    def __init__(self, boots):
        self.boots, self.reports, self.asked = list(boots), {}, []
        self.stop, self.report = threading.Event(), self.reports.__setitem__

    def boot(self, lines):
        self.asked.append(lines)
        boot = judge.parse(self.boots.pop(0))
        for line, result in boot.results.items():
            self.report(line, result)
        return boot, False


READY = "LTP:READY\n"
END = "LTP:BEGIN:{0}:s/t\nLTP:END:{0}:s/t:rc=0:sig=0:timeout=0:ms=1\n"


class WorkerTest(unittest.TestCase):
    def test_it_goes_on_behind_a_crash(self):
        worker = FakeWorker([READY + END.format(1) + "LTP:BEGIN:2:s/t\nLazyOS PANIC: oops\n",
                             READY + END.format(3) + "LTP:DONE\n"])
        worker.run([1, 2, 3])
        self.assertEqual(worker.asked, [[1, 2, 3], [3]])
        self.assertEqual([worker.reports[n].status for n in (1, 2, 3)], ["PASS", "CRASH", "PASS"])

    def test_a_panic_between_tests_is_the_last_ones(self):
        worker = FakeWorker([READY + END.format(1) + "LazyOS PANIC: oops\n",
                             READY + END.format(2) + "LTP:DONE\n"])
        worker.run([1, 2])
        self.assertEqual(worker.reports[1], Result("CRASH", "oops"))
        self.assertEqual(worker.reports[2].status, "PASS")

    def test_a_guest_that_runs_nothing_is_an_error(self):
        for logs in ([""] * guest.BOOT_TRIES, [READY], [READY + "LTP:ERROR:no list\n"]):
            with self.assertRaises(guest.GuestError):
                FakeWorker(logs).run([1])


class RunTest(unittest.TestCase):
    """`guest.run` with stand-ins for its workers."""

    def run_workers(self, act):
        done = []

        class Stub:
            def __init__(self, index, _options, _report, stop):
                self.index, self.stop = index, stop

            def run(self, lines):
                act(self, lines)
                done.append(lines)

            def close(self):
                pass
        with tempfile.TemporaryDirectory() as folder, mock.patch.object(guest, "Worker", Stub):
            options = guest.Options(Path("i"), Path(folder), jobs=2, chunk=1)
            try:
                guest.run(list(range(1, 101)), options, None)
            except (guest.GuestError, KeyboardInterrupt) as error:
                return done, error
        return done, None

    def test_every_chunk_runs(self):
        done, error = self.run_workers(lambda worker, lines: None)
        self.assertEqual((sorted(done), error), ([[n] for n in range(1, 101)], None))

    def test_one_failure_ends_the_others(self):
        for kind in (guest.GuestError, KeyboardInterrupt):
            def act(worker, _lines, kind=kind):
                if worker.index == 0:
                    raise kind("no boot")
                worker.stop.wait(10)
            done, error = self.run_workers(act)
            self.assertIsInstance(error, kind)
            self.assertLess(len(done), 3)

    def test_the_largest_chunk_fits_its_block(self):
        lines = guest.spread(list(range(1, 9999)), run.MAX_CHUNK)
        self.assertLessEqual(len(runcfg.block(lines[0], 999)), runcfg.BLOCK)


class ExecuteTest(unittest.TestCase):
    """`run.execute` over a stand-in for the guests."""

    def execute(self, *runs):
        runs = list(runs)

        def fake(lines, options, report):
            for line, status in runs.pop(0).items():
                if status == "ERROR":
                    raise guest.GuestError("no boot")
                self.assertIn(line, lines)
                report(line, Result(status))
        options = guest.Options(Path("i"), Path("l"))
        expected = {"s/a": Result("PASS"), "s/b": Result("FAIL")}
        with mock.patch.object(guest, "run", fake), mock.patch("builtins.print"):
            return run.execute(["s/a", "s/b"], [1, 2], options, expected, retry=True)

    def test_a_pass_the_second_time_is_flaky(self):
        outcome = self.execute({1: "FAIL", 2: "FAIL"}, {1: "PASS"})
        self.assertEqual((outcome.worse, outcome.flaky), ([], ["s/a"]))
        self.assertEqual(outcome.results["s/a"].status, "PASS")

    def test_a_crash_stays_one(self):
        outcome = self.execute({1: "FAIL", 2: "CRASH"}, {1: "PASS"})
        self.assertEqual((outcome.worse, outcome.flaky), (["s/b"], ["s/a"]))
        self.assertEqual(outcome.results["s/b"].status, "CRASH")

    def test_results_so_far_survive_a_guest_error(self):
        outcome = self.execute({1: "PASS", 2: "ERROR"})
        self.assertEqual((outcome.error, list(outcome.results)), ("no boot", ["s/a"]))


class RunCfgTest(unittest.TestCase):
    def test_ranges(self):
        self.assertEqual(runcfg.ranges([5, 1, 2, 3, 9, 8]), [(1, 3), (5, 5), (8, 9)])

    def test_the_block_is_one_block(self):
        block = runcfg.block([1, 2, 3, 7], 30)
        self.assertEqual(len(block), runcfg.BLOCK)
        self.assertIn(b"\npick=1-3,7\nlimit=30\n", block)
        with self.assertRaises(ValueError):
            runcfg.block(list(range(1, 5000, 2)), 30)

    def test_rewrite_in_an_image(self):
        with tempfile.TemporaryDirectory() as folder:
            image = Path(folder) / "disk.img"
            image.write_bytes(bytes(8192) + runcfg.block([], 0) + b"\xff" * 4096)
            at = runcfg.find(image)
            self.assertEqual(at, 8192)
            runcfg.write(image, at, [4, 5], 60)
            data = image.read_bytes()
            self.assertEqual(data[at:at + 4096], runcfg.block([4, 5], 60))
            self.assertEqual((data[:at], data[at + 4096:]), (bytes(8192), b"\xff" * 4096))
            with self.assertRaises(ValueError):
                runcfg.write(image, 0, [1], 60)
            for bad in (bytes(8192), runcfg.block([], 0) * 2, b"x" + runcfg.block([], 0)):
                image.write_bytes(bad)
                with self.assertRaises(ValueError):
                    runcfg.find(image)


class TestListTest(unittest.TestCase):
    def test_collect(self):
        with tempfile.TemporaryDirectory() as folder:
            stage = Path(folder)
            for name in ("runtest/syscalls", "testcases/bin/abort01", "testcases/bin/pipeio",
                         "testcases/open_posix_testsuite/conformance/interfaces/abort/1-1.run-test",
                         "testcases/open_posix_testsuite/functional/mqueues/send.run-test"):
                path = stage / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text("")
            (stage / "runtest" / "syscalls").write_text(
                "# a comment\nabort01 abort01\n\npipeio_1 pipeio -c 5\nfmtmsg01\tfmtmsg01\ngone\tgone\n")
            (stage / "posix-failed.txt").write_text("conformance/interfaces/abort/9-1\n")
            tests, missing = testlist.collect(stage, {"fmtmsg01": "glibc only"})
        posix = "testcases/open_posix_testsuite"
        self.assertEqual(tests, [
            ("syscalls/abort01", "abort01"), ("syscalls/pipeio_1", "pipeio -c 5"),
            ("posix/abort/1-1", f"{posix}/conformance/interfaces/abort/1-1.run-test"),
            ("posix/functional/mqueues/send", f"{posix}/functional/mqueues/send.run-test")])
        self.assertEqual(missing, [("syscalls/fmtmsg01", "glibc only"),
                                   ("syscalls/gone", "gone is not built"),
                                   ("posix/abort/9-1", "does not compile against musl")])

    def test_the_committed_exclusions_give_reasons(self):
        reasons = testlist.excluded(build.EXCLUDE.read_text("utf-8"))
        self.assertIn("fmtmsg01", reasons)
        self.assertTrue(all(reasons.values()))

    @unittest.skipUnless(run.EXPECTED.is_file(), "no expectations yet")
    def test_the_committed_expectations_load(self):
        self.assertGreater(len(judge.load(run.EXPECTED.read_text("utf-8"))), 1000)


if __name__ == "__main__":
    unittest.main()
