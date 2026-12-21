#!/usr/bin/env python3
"""Self-test of the WA5 measures (`perf_stats.py`, and `perf.py`'s module
strip), on made-up reports: `python tools/wasm/test_perf_stats.py`."""

from __future__ import annotations

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import browser_judge  # noqa: E402
import perf  # noqa: E402
import perf_stats  # noqa: E402

TITLE = "UI:RECT x={} y={} w=664 h=22 name=title:Settings"
COMPOSE = ("XUID:COMPOSE repaints={} kpx={} compose_us={} present_us={} compose_us_per_mpx=1 "
           "present_us_per_mpx=1 worst_us={}")


def a_drag(**over) -> dict:
    drag = {
        "startedAt": 10_000, "since": 1000.0, "until": 1100.0, "from": [340, 163], "to": [300, 193],
        "moves": 6, "sentMs": 6400, "lateMs": [0, 1], "frames": 5,
        "drawnAt": [990.0, 1010.0, 1026.0, 1043.0, 1060.0, 1110.0],
        "drawMs": [0.5, 0.7], "wakeMs": [4.0], "inputToPixelMs": [9.0, 30.0],
        "rectBefore": [208, 152, 664, 22],
        "lines": [
            {"line": COMPOSE.format(3, 300, 900, 300, 600), "at": 10_050},
            {"line": COMPOSE.format(100, 20_000, 50_000, 30_000, 2000), "at": 15_500},
            {"line": TITLE.format(168, 182), "at": 16_500},
        ],
    }
    drag.update(over)
    return drag


class Script(unittest.TestCase):
    def test_the_judges_script_comes_first_and_whole(self) -> None:
        steps = perf_stats.script()
        judged = [step for step in steps if "memory" not in step]
        self.assertEqual(judged[:len(browser_judge.SCRIPT)], browser_judge.SCRIPT)
        names = [step["memory"] for step in steps if "memory" in step]
        self.assertEqual(names, ["login", "desktop", "apps", "dragged"])

    def test_the_drag_comes_after_the_judges_last_shot(self) -> None:
        steps = perf_stats.script()
        last_shot = max(i for i, step in enumerate(steps) if step.get("shot") in browser_judge.SHOTS)
        drag = next(i for i, step in enumerate(steps) if "drag" in step)
        self.assertGreater(drag, last_shot)
        self.assertGreaterEqual(steps[drag]["frames"] * steps[drag]["interval"], 10_000 + 1000)
        self.assertNotIn(perf_stats.DRAGGED_SHOT, browser_judge.SHOTS)
        self.assertEqual(steps[drag + 3], {"shot": perf_stats.DRAGGED_SHOT})


class Numbers(unittest.TestCase):
    def test_spread(self) -> None:
        self.assertIsNone(perf_stats.spread([]))
        got = perf_stats.spread(list(range(1, 101)))
        self.assertEqual((got["n"], got["p50"], got["p95"], got["max"]), (100, 50, 95, 100))
        self.assertEqual(perf_stats.spread([7])["p95"], 7)
        # Nearest rank with an odd count: the median of 1..5 is 3, of 1..9 is 5.
        self.assertEqual(perf_stats.spread([5, 1, 4, 2, 3])["p50"], 3)
        self.assertEqual(perf_stats.spread(list(range(1, 10)))["p50"], 5)
        self.assertEqual(perf_stats.spread(list(range(1, 31)))["p95"], 29)

    def test_intervals_only_inside_the_window(self) -> None:
        self.assertEqual(perf_stats.intervals([990, 1010, 1026, 1110], 1000, 1100), [16])

    def test_compose_takes_a_period_of_drag_only(self) -> None:
        drag = a_drag()
        got = perf_stats.compose_cost(drag["lines"], drag["startedAt"], drag["sentMs"])
        self.assertEqual(got["repaints"], 100)
        self.assertAlmostEqual(got["compose_us_per_repaint"], 500)
        self.assertAlmostEqual(got["present_us_per_repaint"], 300)
        # The first line's period began before the drag; a line after the
        # release is not the drag's.
        early = [{"line": COMPOSE.format(3, 1, 1, 1, 1), "at": 12_000},
                 {"line": COMPOSE.format(3, 1, 1, 1, 1), "at": 17_000}]
        self.assertIsNone(perf_stats.compose_cost(early, 10_000, 6400))
        self.assertIsNone(perf_stats.compose_cost(drag["lines"][:1], 10_000, 6400))


class Drag(unittest.TestCase):
    def test_a_drag_that_moved_the_window(self) -> None:
        log = "\n".join([TITLE.format(208, 152), TITLE.format(168, 182)])
        got = perf_stats.drag_metrics(a_drag(), log)
        self.assertTrue(got["moved"])
        self.assertEqual(got["frame_ms"]["n"], 3)
        self.assertEqual(got["frame_ms"]["max"], 17)
        self.assertAlmostEqual(got["fps"], 50)

    def test_a_window_left_behind(self) -> None:
        got = perf_stats.drag_metrics(a_drag(), TITLE.format(208, 152))
        self.assertFalse(got["moved"])

    def test_a_drag_that_ends_where_it_began_proves_nothing(self) -> None:
        got = perf_stats.drag_metrics(a_drag(to=[340, 163]), TITLE.format(208, 152))
        self.assertFalse(got["moved"])

    def test_the_scripts_drag_ends_half_a_period_out(self) -> None:
        # `host/drag.mjs`'s `path`: the last move is at `frames / period`
        # on a triangle wave from 0 up to 1 and back, y at half x's rate.
        def triangle(phase: float) -> float:
            part = phase % 1
            return 2 * part if part < 0.5 else 2 - 2 * part

        step = perf_stats.DRAG
        cycles = step["frames"] / step["period"]
        dx, dy = step["amplitude"]
        end = (-round(dx * triangle(cycles)), round(dy * triangle(cycles / 2)))
        self.assertEqual(end, (-160, 45))


class Memory(unittest.TestCase):
    SAMPLE = {"name": "apps", "workers": {"alive": 40, "idle": 3, "peak": 41, "threads": 60},
              "os": {"tree": 6, "processes": 6, "resident": 300 << 20, "committed": 2 << 30,
                     "largest": {"pid": 1, "name": "chrome", "resident": 250 << 20}}}

    def test_samples_in_mib(self) -> None:
        got = perf_stats.memory_metrics([self.SAMPLE])["apps"]
        self.assertEqual((got["resident_mib"], got["committed_mib"], got["largest_resident_mib"]),
                         (300, 2048, 250))
        self.assertEqual(got["workers"]["alive"], 40)

    def test_a_canvas_that_differs_after_the_drag_is_a_problem(self) -> None:
        log = "\n".join([TITLE.format(208, 152), TITLE.format(168, 182)])
        memory = perf_stats.memory_metrics([{**self.SAMPLE, "name": n} for n in ("login", "desktop", "apps", "dragged")])
        metrics = {"drag": perf_stats.drag_metrics(a_drag(), log), "memory": memory}
        self.assertEqual(perf_stats.problems({**metrics, "dragged_differ": 0}), [])
        self.assertEqual(len(perf_stats.problems({**metrics, "dragged_differ": 12})), 1)

    def test_a_failed_sample_is_a_problem(self) -> None:
        metrics = {"drag": perf_stats.drag_metrics(a_drag(), TITLE.format(168, 182)),
                   "memory": perf_stats.memory_metrics([{"name": "login", "os": {"error": "no"}}])}
        found = perf_stats.problems(metrics)
        self.assertTrue(any("login" in problem for problem in found))
        self.assertTrue(any("desktop" in problem for problem in found))
        self.assertIn("no drag was measured", perf_stats.problems({"drag": None, "memory": {}}))

    def test_a_process_missed_or_a_draw_dropped_is_a_problem(self) -> None:
        log = "\n".join([TITLE.format(208, 152), TITLE.format(168, 182)])
        missed = {**self.SAMPLE, "os": {**self.SAMPLE["os"], "tree": 7}}
        memory = perf_stats.memory_metrics([{**missed, "name": n} for n in ("login", "desktop", "apps", "dragged")])
        found = perf_stats.problems({"drag": perf_stats.drag_metrics(a_drag(frames=9), log), "memory": memory})
        self.assertTrue(any("kept 6 of the drag's 9 draws" in problem for problem in found))
        self.assertEqual(sum("6 of the browser's 7 processes" in problem for problem in found), 4)


class Strip(unittest.TestCase):
    def test_custom_sections_go_and_the_rest_stays(self) -> None:
        header = b"\0asm\x01\0\0\0"
        typed = bytes([1, 4, 1, 0x60, 0, 0])
        custom = bytes([0, 6, 4]) + b"name" + b"x"
        self.assertEqual(perf.without_custom(header + custom + typed + custom), header + typed)
        with self.assertRaises(ValueError):
            perf.without_custom(b"ELF")
        # A section running past the end, a size cut short.
        for cut in (header + bytes([1, 9, 1]), header + bytes([1, 0x80])):
            with self.assertRaises(ValueError):
                perf.without_custom(cut)

    def test_the_volumes_programs_come_from_its_source(self) -> None:
        names = perf.volume_programs()
        self.assertEqual(names[0], "init")
        self.assertIn("xuid", names)
        self.assertNotIn("xui-shell", names)
        self.assertEqual(len(names), len(set(names)))

    def test_a_long_size(self) -> None:
        self.assertEqual(perf.leb128(bytes([0xE5, 0x8E, 0x26]), 0), (624485, 3))


if __name__ == "__main__":
    unittest.main()
