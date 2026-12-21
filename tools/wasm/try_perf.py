#!/usr/bin/env python3
"""Measure the `/try/` bundle the way `perf.py` measures the native page (WA5).

`/try/` serves QEMU compiled to WebAssembly, booting the x86-64 desktop
image (PR #1064); `pages.yml` pins its asset, `lazyos-web-try-<digest>.tar.gz`
from the `web-try` release. This takes an unpacked copy of it (fetching it
is left to the person running this), serves it on 127.0.0.1 only and drives
it in headless Chrome and Firefox (`host/try_page.mjs`):

* the time from the page's opening to the desktop (`SHELL:UP:PASS`; the
  image logs `user` in by itself), and to the steps before it;
* Calculator, Docs, Paint and Settings opened from the Start menu, each
  from its row's click to its `UP` line (the image has no Picture Viewer);
* a drag of Settings by its title bar, as `perf.py`'s (`perf_stats.DRAG`'s
  moves, through the emulator's relative mouse): `xuid`'s own
  `XUID:COMPOSE` cost per repaint, and the canvas draws over it;
* the browser's memory (`host/memory.mjs`, the same figure as the native
  page's) at the desktop, with the apps up, and after the drag;
* the bundle's files, as served (gzip) and raw.

The page has no `UI:RECT` lines (the image is not built with
`LAZYOS_UI_PROBE=1`), so the clicks are pixels of its 1280x720 desktop,
read off its screenshots.

Usage
-----
    python tools/wasm/try_perf.py --bundle <unpacked dir> [--runs 5] [--browsers chrome,firefox]
"""

from __future__ import annotations

import argparse
import gzip
import json
import shutil
import statistics
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools" / "wasm"))
sys.path.insert(0, str(ROOT / "tools"))
sys.path.insert(0, str(ROOT / "tools" / "screenshot"))

import lazyos_target  # noqa: E402
import perf  # noqa: E402
import perf_stats  # noqa: E402
from pngstats import decode_png  # noqa: E402
from run import check_node, find_node  # noqa: E402

DRIVER = ROOT / "tools" / "wasm" / "host" / "try_page.mjs"
OUT = ROOT / "target" / "wasm-page"
# The bundle's emulator is the x86-64 row's QEMU, its three big files gzipped.
EMULATOR = lazyos_target.find("x86_64").qemu
GZIPPED = ("out.js.gz", f"{EMULATOR}.wasm.gz", f"{EMULATOR}.data.gz")
# The desktop's pixels (1280x720): the Start button, each app's category
# and row in the Start menu, and Settings' title bar where it opens.
START = [44, 703]
APPS = (
    ("os.lazy.calc", "CALC", [90, 479], [297, 503]),
    ("os.lazy.docs", "DOCS", [90, 551], [283, 551]),
    ("os.lazy.paint", "PAINT", [90, 527], [283, 551]),
    ("os.lazy.settings", "SETTINGS", [90, 575], [291, 599]),
)
SETTINGS_TITLE = [400, 114]
MARKS = ("INIT:", "XUID:UP:PASS", "LOGIN:AUTOLOGIN:PASS", "PKGD:PROVISION:DONE", "SHELL:UP:PASS",
         "SHELL:DESKTOP:PASS")


def script() -> list:
    """The run: the desktop, the four apps, the drag, memory samples."""
    steps = [{"wait_for": "SHELL:DESKTOP:PASS", "seconds": 300}, {"wait": 3000},
             {"shot": "desktop.png"}, {"memory": "desktop"},
             # The first press after the page opens does not reach the
             # shell: spend it on the empty desktop.
             {"click": [900, 300]}, {"wait": 1000}]
    for package, channel, category, row in APPS:
        steps += [
            {"click": START, "until": "SHELL:MENU:OPEN", "seconds": 30, "retries": 3},
            {"click": category, "until": "SHELL:SUBMENU:OPEN", "seconds": 30, "retries": 2},
            # Across into the submenu on the category's row, then down to
            # the app's: a straight line would cross the next category.
            {"move": [row[0], category[1]]},
            {"click": row, "until": f"INIT:LAUNCH:PASS app={package}", "seconds": 60, "retries": 1},
            {"wait_for": f"{channel}:UP:PASS", "seconds": 120},
            {"wait": 2000},
        ]
    drag = {key: value for key, value in perf_stats.DRAG.items() if key != "drag"}
    steps += [{"wait": 5000}, {"shot": "apps.png"}, {"memory": "apps"},
              {"drag": SETTINGS_TITLE, **drag}, {"wait": 3000}, {"shot": "dragged.png"},
              {"memory": "dragged"}]
    return steps


def first_at(seen: list, text: str, after: int = 0) -> int | None:
    return next((entry["at"] for entry in seen if entry["at"] >= after and text in entry["line"]), None)


def pixel(image: tuple, at: list) -> bytes | None:
    width, height, channels, pixels = image
    x, y = at
    if not (0 <= x < width and 0 <= y < height):
        return None
    start = (y * width + x) * channels
    return pixels[start:start + 3]


def title_moved(out: Path, drag: dict) -> bool | None:
    """Whether Settings' title bar left the press point for where the
    pointer let it go: its colour under the press in `apps.png`, found at
    either side of the release point in `dragged.png` (the pointer itself
    covers that point) and no longer under the press. None without both
    shots. Looser than the native page's `UI:RECT` check: it finds the bar
    near the release point, not its exact place."""
    if not (out / "apps.png").is_file() or not (out / "dragged.png").is_file():
        return None
    before, after = decode_png(out / "apps.png"), decode_png(out / "dragged.png")
    start, end = drag["from"], drag["to"]
    title = pixel(before, start)
    near = [pixel(after, [end[0] + dx, end[1]]) for dx in (-40, 40)]
    return title is not None and all(p == title for p in near) and pixel(after, start) != title


def run_metrics(report: dict, out: Path) -> dict:
    """What one run measured."""
    seen = report.get("seen") or []
    clicks = report.get("clicks") or []
    marks = {mark: first_at(seen, mark) for mark in MARKS}
    ups = {}
    for package, channel, _, _ in APPS:
        # From the row's first press, as `browser_judge.timings` counts.
        clicked = [c["clickedAt"] for c in clicks
                   if c.get("until") == f"INIT:LAUNCH:PASS app={package}" and c.get("clickedAt") is not None]
        up = first_at(seen, f"{channel}:UP:PASS", clicked[-1]) if clicked else None
        ups[channel] = up - clicked[-1] if up is not None else None
    drags = report.get("drags") or []
    drag = None
    if drags:
        d = drags[-1]
        seconds = d["sentMs"] / 1000
        drag = {
            "moves": d["moves"], "sent_ms": d["sentMs"], "late_ms": perf_stats.spread(d["lateMs"]),
            "canvas_draws": d["canvasDraws"], "canvas_fps": d["canvasDraws"] / seconds if seconds else None,
            "guest_frames": d["guestFrames"], "guest_fps": d["guestFrames"] / seconds if seconds else None,
            "compose": perf_stats.compose_cost(d["lines"], d["startedAt"], d["sentMs"]),
            "moved": title_moved(out, d),
        }
    return {
        "browser": report.get("browser", "unknown"),
        "marks_ms": marks,
        "menu_click_to_up_ms": ups,
        "drag": drag,
        "memory": perf_stats.memory_metrics(report.get("memory") or []),
        "page_errors": [str(error)[:300] for error in report.get("errors") or []],
    }


def problems(report: dict, metrics: dict) -> list[str]:
    found = [] if report.get("ok") else [f"the driver stopped: {str(report.get('error'))[:300]}"]
    if metrics["marks_ms"]["SHELL:UP:PASS"] is None:
        found.append("no desktop")
    found += [f"{ch} did not start" for ch, ms in metrics["menu_click_to_up_ms"].items() if ms is None]
    if not metrics["drag"] or metrics["drag"]["compose"] is None:
        found.append("no XUID:COMPOSE period of drag repaints only")
    elif metrics["drag"]["moved"] is None:
        found.append("no shot before or after the drag")
    elif not metrics["drag"]["moved"]:
        found.append("Settings' title bar is not where the drag ended")
    for name in ("desktop", "apps", "dragged"):
        sample = metrics["memory"].get(name)
        if not sample or sample["error"] or sample["resident_mib"] is None:
            found.append(f"no memory sample {name}")
        elif sample["tree"] != sample["processes"]:
            found.append(f"memory {name}: {sample['processes']} of {sample['tree']} processes counted")
    return found


def one_run(node: str, kind: str, index: int, args) -> dict:
    out = OUT / f"{args.name}-{kind}-{index}"
    # A run reads only what it wrote: no shot of an earlier one.
    shutil.rmtree(out, ignore_errors=True)
    if out.exists():
        return {"run": index, "dir": str(out), "problems": [f"{out} could not be emptied"]}
    out.mkdir(parents=True)
    steps, log, report_path = out / "steps.json", out / "serial.log", out / "report.json"
    steps.write_text(json.dumps(script(), indent=1), encoding="utf-8")
    stuck = []
    with tempfile.TemporaryDirectory(prefix="lazyos-try-", dir=args.scratch, ignore_cleanup_errors=True) as scratch:
        command = [node, str(DRIVER), "--bundle", str(args.bundle), "--script", str(steps),
                   "--out", str(out), "--log", str(log), "--report", str(report_path),
                   "--scratch", scratch, "--seconds", str(args.seconds), "--kind", kind]
        # The driver stops itself at --seconds; this is for a driver that
        # cannot, or a harness interrupted. Its browser goes with it: the
        # whole tree is ended. (The driver keeps the terminal's process
        # group, so Ctrl-C reaches it and its browser as before.)
        driver = subprocess.Popen(command, cwd=ROOT)
        try:
            driver.wait(timeout=args.seconds + 180)
        except subprocess.TimeoutExpired:
            stuck.append("the driver did not stop")
        finally:
            if driver.poll() is None:
                end_tree(driver)
    if not report_path.is_file():
        return {"run": index, "dir": str(out), "problems": stuck + ["the driver left no report"]}
    try:
        report = json.loads(report_path.read_text(encoding="utf-8"))
    except json.JSONDecodeError:
        # A driver ended while it wrote its report.
        return {"run": index, "dir": str(out), "problems": stuck + ["the driver's report is cut short"]}
    metrics = run_metrics(report, out)
    return {"run": index, "dir": str(out), "problems": stuck + problems(report, metrics), **metrics}


def end_tree(process: subprocess.Popen) -> None:
    """End `process` and everything it started (the browser's processes)."""
    if sys.platform == "win32":
        subprocess.run(["taskkill", "/T", "/F", "/PID", str(process.pid)],
                       capture_output=True, check=False, timeout=30)
    else:
        # The browser is the driver's child; its helpers end with it.
        subprocess.run(["pkill", "-KILL", "-P", str(process.pid)], check=False, timeout=30)
        process.kill()
    try:
        process.wait(timeout=30)
    except subprocess.TimeoutExpired:
        pass


def ranges(runs: list) -> dict:
    good = [run for run in runs if not run["problems"]]

    def span(values: list) -> dict | None:
        values = [v for v in values if isinstance(v, (int, float))]
        return {"min": min(values), "median": statistics.median(values), "max": max(values)} if values else None

    def path(run, keys):
        for key in keys:
            run = run.get(key) if isinstance(run, dict) else None
        return run

    wanted = {
        **{"open_to_" + "_".join(filter(None, mark.lower().split(":"))) + "_ms": ("marks_ms", mark)
           for mark in MARKS},
        **{f"up_ms_{ch}": ("menu_click_to_up_ms", ch) for _, ch, _, _ in APPS},
        "drag_canvas_fps": ("drag", "canvas_fps"),
        "drag_guest_fps": ("drag", "guest_fps"),
        "drag_repaints": ("drag", "compose", "repaints"),
        "drag_kpx_per_repaint": ("drag", "compose", "kpx_per_repaint"),
        "drag_compose_us": ("drag", "compose", "compose_us_per_repaint"),
        "drag_present_us": ("drag", "compose", "present_us_per_repaint"),
        "drag_worst_us": ("drag", "compose", "worst_us"),
        "drag_late_p95": ("drag", "late_ms", "p95"),
        "drag_late_max": ("drag", "late_ms", "max"),
        **{f"mem_{n}_mib": ("memory", n, "resident_mib") for n in ("desktop", "apps", "dragged")},
        **{f"mem_{n}_committed_mib": ("memory", n, "committed_mib") for n in ("desktop", "apps", "dragged")},
        **{f"mem_{n}_largest_mib": ("memory", n, "largest_resident_mib") for n in ("desktop", "apps")},
    }
    return {"passed": len(good), "runs": len(runs),
            **{name: span([path(run, keys) for run in good]) for name, keys in wanted.items()}}


def bundle_sizes(directory: Path, tarball: Path | None) -> dict:
    """The files as served (the three big ones gzipped) and raw."""
    files = sorted(p for p in directory.rglob("*") if p.is_file())
    served = sum(p.stat().st_size for p in files)
    raw = {}
    for name in GZIPPED:
        with gzip.open(directory / name, "rb") as stream:
            raw[name[:-3]] = sum(len(chunk) for chunk in iter(lambda: stream.read(1 << 20), b""))
    small = sum(p.stat().st_size for p in files if p.name not in GZIPPED)
    return {"tarball": tarball.stat().st_size if tarball else None, "served": served,
            "served_by_file": {p.relative_to(directory).as_posix(): p.stat().st_size for p in files},
            "raw_big_files": raw, "raw_total": small + sum(raw.values())}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--bundle", type=Path, required=True, help="the unpacked bundle")
    parser.add_argument("--tarball", type=Path, help="the asset it came from (for its size)")
    parser.add_argument("--node", help="the node binary")
    parser.add_argument("--browsers", default="chrome,firefox")
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--name", default="try")
    parser.add_argument("--scratch", help="where the browser's profile goes")
    parser.add_argument("--seconds", type=int, default=900)
    parser.add_argument("--quiet-wait", type=int, default=3600)
    args = parser.parse_args()
    args.bundle = args.bundle.resolve()
    if not (args.bundle / "index.html").is_file():
        sys.exit(f"{args.bundle}: no index.html, not an unpacked bundle")
    node = find_node(args.node)
    check_node(node)
    summary = {"host": perf.host(), "bundle": bundle_sizes(args.bundle, args.tarball), "browsers": {}}
    print(json.dumps(summary["bundle"]["raw_big_files"]), flush=True)
    for kind in args.browsers.split(","):
        runs = []
        for index in range(1, args.runs + 1):
            perf.wait_quiet(args.quiet_wait)
            runs.append(one_run(node, kind, index, args))
            print(f"{kind} run {index}: {runs[-1]['problems'] or 'PASS'}", flush=True)
        summary["browsers"][kind] = {"versions": sorted({r.get("browser", "?") for r in runs}),
                                     "ranges": ranges(runs), "runs": runs}
    out = OUT / args.name / "summary.json"
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(summary, indent=1), encoding="utf-8")
    print(f"summary: {out}")
    return 1 if any(r["problems"] for b in summary["browsers"].values() for r in b["runs"]) else 0


if __name__ == "__main__":
    raise SystemExit(main())
