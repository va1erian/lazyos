#!/usr/bin/env python3
"""Self-test of the page boot's judge (`browser_judge.py`): a good run
passes, and each way a run can look good without being so fails."""

from __future__ import annotations

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from browser_judge import (  # noqa: E402
    CLICKED, HEIGHT, PRESSED, REQUIRED, WIDTH, has, judge_log, judge_pixels, judge_report, stop_lines,
    summary,
)

GOOD_COMPARES = ["WASM:PAGE:COMPARE:desktop:differ=0", "WASM:PAGE:COMPARE:input:differ=0"]


# The release after the click: a good run has it after the press.
RELEASE = "INPUTD:POINTER x=600 y=200 buttons=0x0 wheel=0,0"


def log(*extra: str, drop: str | None = None) -> str:
    lines = [line for line in REQUIRED if line != drop]
    release = [] if drop is not None and drop in RELEASE else [RELEASE]
    return "\n".join(["LazyOS: kernel entered", *lines, *release, *GOOD_COMPARES, *extra])


def report(**page) -> dict:
    base = {
        "screen": {"frames": 30, "rows": 8000, "drawMs": [0.4, 0.5], "wakeMs": [12.0, 14.0]},
        "input": {"keys": 4, "packets": 3, "sent": 12, "dropped": 0},
        "inputToPixelMs": [13.0],
    }
    base.update(page)
    return {"ok": True, "isolated": True, "browser": "firefox 163.0", "page": base}


def image(fill: tuple, box_fill: tuple | None = None, size=(WIDTH, HEIGHT)) -> tuple:
    """A decoded RGB image of `fill`, with `CLICKED` painted `box_fill`."""
    width, height = size
    pixels = bytearray(bytes(fill) * (width * height))
    if box_fill is not None:
        x0, y0, x1, y1 = CLICKED
        for y in range(y0, y1):
            for x in range(x0, x1):
                at = (y * width + x) * 3
                pixels[at:at + 3] = bytes(box_fill)
    return width, height, 3, bytes(pixels)


class LogTest(unittest.TestCase):
    def test_a_good_log_passes(self):
        self.assertEqual(judge_log(log()), [])

    def test_each_required_line_is_needed(self):
        for line in REQUIRED:
            with self.subTest(line=line):
                problems = judge_log(log(drop=line))
                self.assertTrue(any(line in problem for problem in problems), problems)

    def test_fatal_lines_fail(self):
        for line in [
            "LazyOS PANIC: oops",
            "wasm: trap: unreachable",
            "PROC:WASM:FAIL:task=3 program trapped",
            "WASM:PAGE:FAIL:not cross-origin isolated",
            "WASM:PAGE:EXCEPTION:Uncaught TypeError",
            "WASM:BROWSER:FAIL:Error: no line",
            "WASM:BROWSER:TIMEOUT:300",
            "WEB:INPUT:DROP losses=1 total=1",
            "[  12.5] WEB:INPUT:DROP losses=3 total=4",
        ]:
            with self.subTest(line=line):
                self.assertTrue(any("fatal" in p for p in judge_log(log(line))))

    def test_a_value_is_matched_whole(self):
        # A pressed button 0x10 is not the left button, 0x1.
        text = log().replace("buttons=0x1", "buttons=0x10")
        self.assertTrue(any(PRESSED in p for p in judge_log(text)), judge_log(text))
        self.assertTrue(has("x buttons=0x1 wheel=0", "buttons=0x1"))
        self.assertTrue(has("x buttons=0x1", "buttons=0x1"))
        self.assertFalse(has("x buttons=0x10", "buttons=0x1"))

    def test_a_run_with_no_report_keeps_why_the_driver_stopped(self):
        told = "WASM:BROWSER:VERSION:x\nWASM:BROWSER:TIMEOUT:600\nWASM:BROWSER:FAIL:Error: no line\n"
        self.assertEqual(
            stop_lines(told), ["WASM:BROWSER:TIMEOUT:600", "WASM:BROWSER:FAIL:Error: no line"]
        )

    def test_a_canvas_apart_from_the_framebuffer_fails(self):
        text = log().replace("COMPARE:input:differ=0", "COMPARE:input:differ=17")
        self.assertTrue(any("17 pixels" in p for p in judge_log(text)))

    def test_a_missing_comparison_fails(self):
        text = log().replace("WASM:PAGE:COMPARE:desktop:differ=0", "")
        self.assertTrue(any("no comparison" in p for p in judge_log(text)))

    def test_a_trap_mid_line_fails(self):
        self.assertTrue(any("fatal" in p for p in judge_log(log("INIT:spawn part wasm: trap: unreachable"))))

    def test_a_machine_that_ended_fails(self):
        self.assertTrue(any("fatal" in p for p in judge_log(log("WASM:PAGE:END:trap:boom"))))

    def test_a_press_never_released_fails(self):
        # The release line only before the press (the move's), none after.
        lines = [line for line in log().splitlines() if line != RELEASE]
        problems = judge_log("\n".join(lines))
        self.assertTrue(any("never released" in p for p in problems), problems)

    def test_a_pointer_elsewhere_fails(self):
        text = log().replace("x=600 y=200 buttons=0x1", "x=601 y=200 buttons=0x1")
        self.assertTrue(judge_log(text))


class ReportTest(unittest.TestCase):
    def test_a_good_report_passes(self):
        self.assertEqual(judge_report(report()), [])

    def test_a_failed_driver_fails(self):
        self.assertTrue(judge_report({"ok": False, "error": "boom"}))

    def test_a_page_not_cross_origin_isolated_fails(self):
        for isolated in (False, None):
            run = report()
            run["isolated"] = isolated
            self.assertEqual(judge_report(run), ["the page was not cross-origin isolated"])
        run = report()
        del run["isolated"]
        self.assertTrue(judge_report(run))

    def test_a_page_that_never_redrew_fails(self):
        self.assertTrue(judge_report(report(screen={"frames": 1})))
        self.assertTrue(judge_report(report(screen=None)))
        # Frames, but no row past the first full copy.
        self.assertTrue(judge_report(report(screen={"frames": 30, "rows": 768})))

    def test_a_machine_that_ended_fails_the_report(self):
        self.assertTrue(judge_report(report(outcome={"op": "trap", "error": "x"})))

    def test_dropped_or_absent_input_fails(self):
        self.assertTrue(judge_report(report(input={"sent": 12, "dropped": 3})))
        self.assertTrue(judge_report(report(input={"sent": 0, "dropped": 0})))
        self.assertTrue(judge_report(report(input=None)))

    def test_the_summary_reads_the_numbers(self):
        numbers = summary(report())
        self.assertEqual(numbers["frames"], 30)
        self.assertEqual(numbers["browser"], "firefox 163.0")
        self.assertIn("median", numbers["draw_ms"])
        self.assertEqual(summary({"page": {}})["input_to_draw_ms"], "n/a")


class PixelTest(unittest.TestCase):
    def test_a_click_that_changed_the_window_passes(self):
        self.assertEqual(judge_pixels(image((20, 20, 40), (200, 70, 70)),
                                      image((20, 20, 40), (70, 170, 90))), [])

    def test_a_click_that_changed_nothing_fails(self):
        same = image((20, 20, 40), (200, 70, 70))
        self.assertTrue(judge_pixels(same, same))

    def test_a_change_outside_the_window_does_not_count(self):
        before = image((20, 20, 40), (200, 70, 70))
        after = image((90, 90, 90), (200, 70, 70))
        self.assertTrue(judge_pixels(before, after))

    def test_a_screenshot_of_another_size_fails(self):
        small = image((0, 0, 0), size=(800, 800))
        self.assertTrue(judge_pixels(small, small))


if __name__ == "__main__":
    unittest.main()
