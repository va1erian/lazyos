#!/usr/bin/env python3
"""Tests of `try_perf.py`'s pure parts (the `/try/` measures, WA5)."""

from __future__ import annotations

import struct
import sys
import tempfile
import unittest
import zlib
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import try_perf  # noqa: E402

GREEN = (57, 114, 82)
DARK = (36, 43, 69)


def write_png(path: Path, width: int, height: int, paint) -> None:
    """An RGB PNG whose pixel (x, y) is `paint(x, y)`."""
    rows = b"".join(b"\0" + bytes(c for x in range(width) for c in paint(x, y)) for y in range(height))

    def chunk(kind: bytes, data: bytes) -> bytes:
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    path.write_bytes(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
                     + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))


def a_report(**extra) -> dict:
    seen = [{"line": "INIT:SHELL:PASS", "at": 7000}, {"line": "SHELL:UP:PASS", "at": 30000},
            {"line": "CALC:UP:PASS", "at": 41000}]
    clicks = [{"at": [297, 503], "clickedAt": 36000, "tries": 2, "until": "INIT:LAUNCH:PASS app=os.lazy.calc"}]
    return {"ok": True, "browser": "Chrome/1", "seen": seen, "clicks": clicks, "memory": [], **extra}


class Script(unittest.TestCase):
    def test_every_click_is_on_the_desktop(self) -> None:
        for step in try_perf.script():
            for key in ("click", "drag"):
                if key in step:
                    x, y = step[key]
                    self.assertTrue(0 <= x < 1280 and 0 <= y < 720, step)

    def test_the_drag_is_perf_pys(self) -> None:
        drag = next(step for step in try_perf.script() if "drag" in step)
        for key in ("frames", "interval", "amplitude", "period"):
            self.assertEqual(drag[key], try_perf.perf_stats.DRAG[key])


class Metrics(unittest.TestCase):
    def test_times_run_from_a_launchs_first_press(self) -> None:
        got = try_perf.run_metrics(a_report(), Path("."))
        self.assertEqual(got["marks_ms"]["SHELL:UP:PASS"], 30000)
        self.assertEqual(got["menu_click_to_up_ms"]["CALC"], 5000)
        self.assertIsNone(got["menu_click_to_up_ms"]["DOCS"])

    def test_an_up_line_before_the_click_does_not_count(self) -> None:
        report = a_report()
        report["seen"][2]["at"] = 35500
        self.assertIsNone(try_perf.run_metrics(report, Path("."))["menu_click_to_up_ms"]["CALC"])

    def test_a_drag_without_its_shots_is_a_problem(self) -> None:
        with tempfile.TemporaryDirectory() as scratch:
            self.assertIsNone(try_perf.title_moved(Path(scratch), {"from": [1, 1], "to": [2, 2]}))

    def test_problems_name_what_is_missing(self) -> None:
        report = a_report(ok=False, error="no DOCS:UP:PASS in 120 s")
        found = try_perf.problems(report, try_perf.run_metrics(report, Path(".")))
        self.assertTrue(found[0].startswith("the driver stopped"))
        self.assertIn("DOCS did not start", found)
        self.assertIn("no memory sample desktop", found)
        self.assertIn("no XUID:COMPOSE period of drag repaints only", found)

    def test_ranges_only_count_runs_that_passed(self) -> None:
        runs = [{"problems": [], "marks_ms": {"SHELL:UP:PASS": 30000}},
                {"problems": [], "marks_ms": {"SHELL:UP:PASS": 34000}},
                {"problems": ["x"], "marks_ms": {"SHELL:UP:PASS": 99000}}]
        got = try_perf.ranges(runs)
        self.assertEqual(got["passed"], 2)
        self.assertEqual(got["open_to_shell_up_pass_ms"], {"min": 30000, "median": 32000.0, "max": 34000})


class TitleMoved(unittest.TestCase):
    def check(self, after_paint) -> bool:
        with tempfile.TemporaryDirectory() as scratch:
            out = Path(scratch)
            write_png(out / "apps.png", 128, 32, lambda x, y: GREEN if y == 4 else DARK)
            write_png(out / "dragged.png", 128, 32, after_paint)
            return try_perf.title_moved(out, {"from": [80, 4], "to": [60, 20]})

    def test_a_title_where_the_pointer_left_it(self) -> None:
        self.assertTrue(self.check(lambda x, y: GREEN if y == 20 else DARK))

    def test_a_title_that_stayed(self) -> None:
        self.assertFalse(self.check(lambda x, y: GREEN if y in (4, 20) else DARK))

    def test_a_title_that_went_elsewhere(self) -> None:
        self.assertFalse(self.check(lambda x, y: GREEN if y == 28 else DARK))


if __name__ == "__main__":
    unittest.main()
