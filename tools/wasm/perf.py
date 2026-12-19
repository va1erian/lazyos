#!/usr/bin/env python3
"""Measure the WebAssembly desktop in a browser (stage WA5).

The measures of `docs/perf/wasm-vs-try.md`: the bundle a host would serve
(the kernel, the boot volume and the page, raw and compressed), and, over
several runs in each browser, the page's opening to the login screen, the
login to the desktop, each core app's start from the Start menu, the frame
times while a window is dragged by its title bar, and the browser's memory
(its processes' private resident bytes, the page's Workers).

Each run is the browser harness's own (`browser.py`, judged in full by
`browser_judge.py`) with the measures added where they change nothing the
judge looks at (`perf_stats.script`). Before each run the host must be
quiet: 8 GB free and no other QEMU or headless browser running (it waits).

Usage
-----
    python tools/wasm/perf.py                          # build, 5 runs in Chrome and in Firefox
    python tools/wasm/perf.py --no-build --runs 3 --browsers chrome
    python tools/wasm/perf.py --bundle-only            # sizes only

Runs go to `target/wasm-page/perf-<browser>-<n>/`, the summary to
`target/wasm-page/perf/summary.json` (`--name` changes `perf`).
"""

from __future__ import annotations

import argparse
import gzip
import json
import re
import shutil
import statistics
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools" / "wasm"))
sys.path.insert(0, str(ROOT / "tools"))

import apps  # noqa: E402
import browser  # noqa: E402
import lazyos_target  # noqa: E402
import packages  # noqa: E402
import perf_stats  # noqa: E402
import programs  # noqa: E402
from run import check_node, find_node  # noqa: E402

WEB = ROOT / "tools" / "wasm" / "web"
RE_IMPORT = re.compile(r"""(?:from\s+|import\s*\(\s*|new URL\(\s*)["'](\.{1,2}/[^"']+\.mjs)["']""")
FREE_GB_MIN = 8.0
# The browsers a harness drives headless: another one running skews times.
BROWSER_EXES = ("chrome.exe", "msedge.exe", "firefox.exe")
# Every QEMU of the target table: a guest running beside the page skews it.
QEMU_EXES = tuple(f"{row.qemu}.exe" for row in lazyos_target.TARGETS if row.qemu)


def page_files() -> list[Path]:
    """The page and every module it loads (imports and Worker scripts,
    followed from `index.html`'s `page.mjs`)."""
    found = {WEB / "index.html"}
    todo = [WEB / "page.mjs"]
    while todo:
        path = todo.pop().resolve()
        if path in found or not path.is_file():
            continue
        found.add(path)
        for name in RE_IMPORT.findall(path.read_text(encoding="utf-8")):
            todo.append(path.parent / name)
    return sorted(found)


def leb128(data: bytes, at: int) -> tuple[int, int]:
    """An unsigned LEB128 at `at`: its value and the offset after it."""
    value = shift = 0
    while True:
        if at >= len(data):
            raise ValueError("a size runs past the module's end")
        byte = data[at]
        at += 1
        value |= (byte & 0x7F) << shift
        shift += 7
        if byte < 0x80:
            return value, at


def without_custom(module: bytes) -> bytes:
    """`module` with its custom sections (names, DWARF line tables) left
    out: what a host would serve (`wasm-strip` does the same)."""
    if module[:4] != b"\0asm":
        raise ValueError("not a wasm module")
    out = bytearray(module[:8])
    at = 8
    while at < len(module):
        start = at
        section = module[at]
        size, body = leb128(module, at + 1)
        at = body + size
        if at > len(module):
            raise ValueError("a section runs past the module's end")
        if section != 0:
            out += module[start:at]
    return bytes(out)


def compressed(data: bytes) -> dict:
    """`data`'s size raw, gzipped (level 9) and brotli'd (quality 11, when
    a `brotli` tool is on PATH)."""
    sizes = {"raw": len(data), "gzip": len(gzip.compress(data, 9, mtime=0)), "brotli": None}
    tool = shutil.which("brotli")
    if tool:
        sizes["brotli"] = len(subprocess.run([tool, "-c", "-q", "11", "-"], input=data,
                                             capture_output=True, check=True).stdout)
    return sizes


RE_VOLUME_PROGRAM = re.compile(r'\("([\w-]+)", fhs::bin::')


def volume_programs() -> list[str]:
    """The native programs the page's volume carries: the names of
    `PROGRAMS` and `DISPLAY_PROGRAMS` in `build_support/wasm_volume.rs`."""
    source = (ROOT / "build_support" / "wasm_volume.rs").read_text(encoding="utf-8")
    start = source.index("pub const PROGRAMS")
    end = source.index("pub const SESSION_APPS")
    return RE_VOLUME_PROGRAM.findall(source[start:end])


def volume_parts() -> dict:
    """What the boot volume carries, by kind (bytes, raw): the native
    programs, the session's WASI programs and the packages' archives."""
    native = [programs.OUT / f"{name}.wasm" for name in volume_programs()]
    session = [apps.RELEASE / f"{name}.wasm" for name in ("xui-greeter", "xui-shell")]
    archives = sorted(packages.OUT.glob("*.lzp"))
    return {
        "native_programs": {p.stem: p.stat().st_size for p in native},
        "session_programs": {p.stem: p.stat().st_size for p in session if p.is_file()},
        "package_archives": {p.stem: p.stat().st_size for p in archives},
    }


def bundle() -> dict:
    """The bundle a host would serve, raw and compressed."""
    kernel = browser.KERNEL.read_bytes()
    files = page_files()
    page = b"".join(path.read_bytes() for path in files)
    out = {
        "kernel_wasm": compressed(kernel),
        "kernel_wasm_stripped": compressed(without_custom(kernel)),
        "volume_img": compressed(browser.VOLUME.read_bytes()),
        "page_and_host_js": compressed(page),
        "page_files": [str(path.relative_to(ROOT)).replace("\\", "/") for path in files],
        "volume_contents": volume_parts(),
    }
    for kind in ("raw", "gzip", "brotli"):
        parts = [out["kernel_wasm_stripped"][kind], out["volume_img"][kind], out["page_and_host_js"][kind]]
        out.setdefault("total_stripped", {})[kind] = None if None in parts else sum(parts)
    return out


def powershell(command: str) -> str:
    return subprocess.run(["powershell", "-NoProfile", "-Command", command], capture_output=True,
                          text=True, check=False).stdout.strip()


def host_busy() -> str | None:
    """Why the host is not quiet enough to measure, or None."""
    if sys.platform != "win32":
        return None
    free = powershell("(Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory/1MB")
    try:
        if float(free.replace(",", ".")) < FREE_GB_MIN:
            return f"{free} GB free"
    except ValueError:
        pass  # No figure: the processes are still checked.
    names = ",".join(f"'{name}'" for name in BROWSER_EXES)
    qemus = ",".join(f"'{name}'" for name in QEMU_EXES)
    others = powershell(
        f"Get-CimInstance Win32_Process | Where-Object {{ @({qemus}) -contains $_.Name -or "
        f"(@({names}) -contains $_.Name -and $_.CommandLine -and "
        "$_.CommandLine -match '(--headless|-headless)') } | ForEach-Object { $_.Name }"
    )
    return f"running: {' '.join(sorted(set(others.split())))}" if others else None


def wait_quiet(limit_s: int) -> None:
    """Wait (30 s at a time) until the host is quiet, up to `limit_s`."""
    deadline = time.monotonic() + limit_s
    while (busy := host_busy()) is not None:
        if time.monotonic() > deadline:
            sys.exit(f"the host never got quiet: {busy}")
        print(f"waiting for a quiet host ({busy})", flush=True)
        time.sleep(30)


def host() -> dict:
    """The machine the numbers come from."""
    if sys.platform != "win32":
        return {"platform": sys.platform}
    return {
        "cpu": powershell("(Get-CimInstance Win32_Processor).Name"),
        "ram_gb": powershell("[math]::Round((Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory/1GB,1)"),
        "os": powershell("(Get-CimInstance Win32_OperatingSystem).Caption"),
    }


def one_run(node: str, kind: str, index: int, args) -> dict:
    """Drive, judge and measure one run."""
    run = browser.Run(f"{args.name}-{kind}-{index}")
    script = perf_stats.script()
    browser.drive(node, kind, None, run, True, args.seconds, args.scratch, script)
    problems = browser.judge(run)
    log = run.log.read_text(encoding="utf-8", errors="replace") if run.log.is_file() else ""
    metrics = {}
    if run.report.is_file():
        metrics = perf_stats.run_metrics(json.loads(run.report.read_text(encoding="utf-8")), log)
        problems += perf_stats.problems(metrics)
    return {"run": index, "dir": str(run.dir), "problems": problems, **metrics}


def ranges(runs: list) -> dict:
    """Each number's range over the runs that passed (min, median, max)."""
    good = [run for run in runs if not run["problems"]]

    def span(values: list) -> dict | None:
        values = [v for v in values if isinstance(v, (int, float))]
        if not values:
            return None
        return {"min": min(values), "median": statistics.median(values), "max": max(values)}

    def path(run: dict, keys: tuple):
        for key in keys:
            run = run.get(key) if isinstance(run, dict) else None
        return run

    wanted = {
        "open_to_login_screen_ms": ("open_to_login_screen_ms",),
        "login_click_to_accepted_ms": ("login_click_to_accepted_ms",),
        "login_click_to_desktop_ms": ("login_click_to_desktop_ms",),
        **{f"up_ms_{ch}": ("menu_click_to_up_ms", ch) for *_, ch, _ in perf_stats.browser_judge.APPS},
        "drag_fps": ("drag", "fps"),
        **{f"drag_frame_ms_{q}": ("drag", "frame_ms", q) for q in ("p50", "p95", "max")},
        **{f"drag_draw_ms_{q}": ("drag", "draw_ms", q) for q in ("p50", "p95", "max")},
        **{f"drag_input_ms_{q}": ("drag", "input_to_next_draw_ms", q) for q in ("p50", "p95", "max")},
        "drag_compose_us": ("drag", "compose", "compose_us_per_repaint"),
        "drag_present_us": ("drag", "compose", "present_us_per_repaint"),
        **{f"mem_{n}_mib": ("memory", n, "resident_mib") for n in ("login", "desktop", "apps", "dragged")},
        **{f"mem_{n}_committed_mib": ("memory", n, "committed_mib") for n in ("desktop", "apps")},
        "workers_alive_apps": ("memory", "apps", "workers", "alive"),
        "workers_peak": ("memory", "dragged", "workers", "peak"),
    }
    return {"passed": len(good), "runs": len(runs),
            **{name: span([path(run, keys) for run in good]) for name, keys in wanted.items()}}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--node", help="the node binary (default: PATH, then known places)")
    parser.add_argument("--browsers", default="chrome,firefox", help="chrome, edge, firefox (comma separated)")
    parser.add_argument("--runs", type=int, default=5, help="runs per browser (default 5)")
    parser.add_argument("--no-build", action="store_true", help="measure what was built last")
    parser.add_argument("--bundle-only", action="store_true", help="the bundle's sizes, no run")
    parser.add_argument("--stripped", action="store_true",
                        help="run the kernel without its custom sections (the one a host would serve)")
    parser.add_argument("--name", default="perf",
                        help="the runs' directories, target/wasm-page/<name>-<browser>-<n>/,"
                             " and the summary's, <name>/ (default perf)")
    parser.add_argument("--scratch", help="where the browser's profile goes (default: the temp dir)")
    parser.add_argument("--seconds", type=int, default=900, help="give up on a run after this long")
    parser.add_argument("--quiet-wait", type=int, default=3600, help="wait this long for a quiet host")
    args = parser.parse_args()
    node = find_node(args.node)
    check_node(node)
    if not args.no_build:
        browser.build_kernel()
        programs.build(with_apps=True)
        if programs.check(node, with_apps=True):
            return 1
        browser.build_volume()
    summary = {"host": host(), "bundle": bundle(), "browsers": {}}
    if args.stripped:
        stripped = browser.TARGET_DIR / "kernel.stripped.wasm"
        stripped.write_bytes(without_custom(browser.KERNEL.read_bytes()))
        browser.KERNEL = stripped
        summary["kernel"] = str(stripped)
    print(json.dumps(summary["bundle"], indent=1), flush=True)
    for kind in [] if args.bundle_only else args.browsers.split(","):
        runs = []
        for index in range(1, args.runs + 1):
            wait_quiet(args.quiet_wait)
            runs.append(one_run(node, kind, index, args))
            print(f"{kind} run {index}: {'PASS' if not runs[-1]['problems'] else runs[-1]['problems']}",
                  flush=True)
        summary["browsers"][kind] = {"versions": sorted({r.get("browser", "?") for r in runs}),
                                     "ranges": ranges(runs), "runs": runs}
    out = browser.TARGET_DIR / args.name / "summary.json"
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(summary, indent=1), encoding="utf-8")
    print(f"summary: {out}")
    failed = [r for b in summary["browsers"].values() for r in b["runs"] if r["problems"]]
    return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
