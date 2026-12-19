"""What a measured run of the page says (stage WA5, `tools/wasm/perf.py`).

The script is the judge's (`browser_judge.SCRIPT`, so a measured run passes
the same gate), with the measures put where they change nothing the judge
looks at: the browser's memory at the login screen, the desktop and with
the five apps up, then, after the last shot, Settings dragged by its title
bar and the memory once more. Pure functions over the driver's report and
the console, so `test_perf_stats.py` checks them without a browser.
"""

from __future__ import annotations

import math
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import browser_judge  # noqa: E402

# The window dragged: the top one once the five apps are up, by its title
# bar, left of its centre (the buttons are on the right).
DRAG_TITLE = "Settings"
DRAG_OFFSET = (-200, 0)
# 750 moves 16 ms apart: 12 s. `xuid` prints `XUID:COMPOSE` at its first
# repaint 5 s or more after its last one (`user/src/bin/xuid/meter.rs`), so
# a drag of over two periods holds two lines, the second of which covers a
# period of drag repaints only, whatever repainted before the drag. The
# path ends half a period out (160 left, 45 down), not where it began, so
# the window's end tells it moved.
DRAG = {
    "drag": {"target": f"title:{DRAG_TITLE}", "offset": list(DRAG_OFFSET)},
    "frames": 750,
    "interval": 16,
    "amplitude": [160, 90],
    "period": 60,
    "seconds": 60,
}
DRAGGED_SHOT = "dragged.png"

RE_COMPOSE = re.compile(
    r"XUID:COMPOSE repaints=(\d+) kpx=(\d+) compose_us=(\d+) present_us=(\d+) .*worst_us=(\d+)"
)
RE_TITLE = re.compile(r"UI:RECT x=(-?\d+) y=(-?\d+) w=\d+ h=\d+ name=title:(.*)$")


def script() -> list:
    """The judge's script with the memory samples and the drag added."""
    steps = []
    for step in browser_judge.SCRIPT:
        steps.append(step)
        shot = step.get("shot")
        if shot == "login.png":
            steps.append({"memory": "login"})
        elif shot == "desktop.png":
            steps.append({"memory": "desktop"})
        elif shot == "apps.png":
            steps.append({"memory": "apps"})
    # The window where the pointer let it go, on a canvas equal to the
    # framebuffer (a shot the judge does not read: `perf.py` reports it).
    steps += [{"wait": 1000}, DRAG, {"wait": 1500}, {"compare": "dragged"},
              {"shot": DRAGGED_SHOT}, {"memory": "dragged"}]
    return steps


def spread(samples: list) -> dict | None:
    """Count, median, 95th percentile and worst of `samples` (nearest rank:
    the smallest sample with at least that share at or below it)."""
    if not samples:
        return None
    ordered = sorted(samples)

    def rank(share: float) -> float:
        return ordered[min(len(ordered) - 1, max(0, math.ceil(share * len(ordered)) - 1))]

    return {"n": len(ordered), "p50": rank(0.5), "p95": rank(0.95), "max": ordered[-1]}


def intervals(drawn_at: list, since: float, until: float) -> list:
    """The times between draws that ended inside [since, until]."""
    inside = sorted(t for t in drawn_at if since <= t <= until)
    return [b - a for a, b in zip(inside, inside[1:])]


def compose_cost(lines: list, started_at: int, sent_ms: int) -> dict | None:
    """The compositor's cost per repaint over the drag: from the last
    `XUID:COMPOSE` line printed during it that is not the first (`lines`
    are those since the drag began; the first line's period began before
    the drag, every later one's began at a line within it)."""
    found = None
    composes = [entry for entry in lines
                if RE_COMPOSE.search(entry["line"]) and started_at <= entry["at"] <= started_at + sent_ms + 100]
    for entry in composes[1:]:
        found = [int(group) for group in RE_COMPOSE.search(entry["line"]).groups()]
    if found is None:
        return None
    repaints, kpx, compose_us, present_us, worst_us = found
    return {
        "repaints": repaints,
        "kpx_per_repaint": kpx / repaints if repaints else 0.0,
        "compose_us_per_repaint": compose_us / repaints if repaints else 0.0,
        "present_us_per_repaint": present_us / repaints if repaints else 0.0,
        "worst_us": worst_us,
    }


def last_title(text: str, title: str) -> tuple | None:
    """The newest title-bar rectangle's corner for window `title`."""
    found = None
    for line in text.splitlines():
        match = RE_TITLE.search(line)
        if match and match.group(3).strip() == title:
            found = (int(match.group(1)), int(match.group(2)))
    return found


def drag_metrics(drag: dict, log: str) -> dict:
    """The page's frame times over a drag, what each draw cost, input to the
    next draw, the compositor's cost, and whether the window ended where
    the pointer did."""
    frame_ms = intervals(drag.get("drawnAt") or [], drag["since"], drag["until"])
    seconds = max(1e-9, (drag["until"] - drag["since"]) / 1000)
    before = drag.get("rectBefore")
    after = last_title(log, DRAG_TITLE)
    expected = None
    if before:
        expected = (before[0] + drag["to"][0] - drag["from"][0], before[1] + drag["to"][1] - drag["from"][1])
    return {
        "moves": drag.get("moves"),
        "sent_ms": drag.get("sentMs"),
        "late_ms": spread(drag.get("lateMs") or []),
        "frames": drag.get("frames"),
        "frames_kept": len(drag.get("drawnAt") or []),
        "fps": drag.get("frames", 0) / seconds,
        "frame_ms": spread(frame_ms),
        "draw_ms": spread(drag.get("drawMs") or []),
        "wake_ms": spread(drag.get("wakeMs") or []),
        "input_to_next_draw_ms": spread(drag.get("inputToPixelMs") or []),
        "compose": compose_cost(drag.get("lines") or [], drag.get("startedAt", 0), drag.get("sentMs", 0)),
        "moved": expected is not None and after == expected and after != tuple(before[:2]),
        "window_before": before[:2] if before else None,
        "window_after": after,
    }


def memory_metrics(samples: list) -> dict:
    """Each memory sample, by name: the browser's processes' private
    resident and committed MiB, its largest process and the page's
    Workers."""
    mib = 1 << 20
    out = {}
    for sample in samples:
        os_side = sample.get("os") or {}
        largest = os_side.get("largest") or {}
        out[sample["name"]] = {
            "processes": os_side.get("processes"),
            "tree": os_side.get("tree"),
            "resident_mib": os_side.get("resident", 0) / mib if "resident" in os_side else None,
            "committed_mib": os_side.get("committed", 0) / mib if "committed" in os_side else None,
            "largest_resident_mib": largest.get("resident", 0) / mib if largest else None,
            "workers": sample.get("workers"),
            "error": os_side.get("error"),
        }
    return out


def run_metrics(report: dict, log: str) -> dict:
    """Everything one run measured."""
    drags = report.get("drags") or []
    return {
        "browser": report.get("browser", "unknown"),
        **browser_judge.timings(report),
        "app_memory": browser_judge.app_memory(log),
        "memory": memory_metrics(report.get("memory") or []),
        "drag": drag_metrics(drags[-1], log) if drags else None,
        "dragged_differ": next((c.get("differ") for c in report.get("compares") or []
                                if c.get("name") == "dragged"), None),
    }


def problems(metrics: dict) -> list[str]:
    """What makes a measured run unusable, beyond the judge's gate."""
    found = [f"the canvas differs from the framebuffer after the drag by {differ} pixels"
             for differ in [metrics.get("dragged_differ")] if differ not in (None, 0)]
    drag = metrics.get("drag")
    if drag is None:
        found.append("no drag was measured")
        drag = {"moved": True, "frame_ms": True, "compose": True, "frames": 0, "frames_kept": 0}
    if drag["frames_kept"] < drag["frames"]:
        found.append(f"the page kept {drag['frames_kept']} of the drag's {drag['frames']} draws")
    if drag["compose"] is None:
        found.append("no XUID:COMPOSE period of drag repaints only")
    if not drag["moved"]:
        found.append(f"the window did not end where the pointer did: {drag['window_before']}"
                     f" -> {drag['window_after']}")
    if not drag["frame_ms"]:
        found.append("no frame drawn during the drag")
    for name in ("login", "desktop", "apps", "dragged"):
        sample = metrics["memory"].get(name)
        if sample is None or sample["resident_mib"] is None:
            found.append(f"no memory sample {name}: {sample and sample.get('error')}")
        elif sample["tree"] != sample["processes"]:
            found.append(f"memory sample {name} counted {sample['processes']} of the browser's"
                         f" {sample['tree']} processes")
    return found
