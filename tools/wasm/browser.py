#!/usr/bin/env python3
"""Boot the WebAssembly kernel's desktop in a headless browser (stage WA3).

The verification of stages WA3a and WA3b (docs/arch-abstraction-plan.md):
the kernel built for `wasm32-unknown-unknown` as a desktop's
(`LAZYOS_DESKTOP=1`: the services and the compositor, no demo clients),
from a boot volume that adds `xuid`, `inputd`, `pkgd`, `mimed` and
`logind`, the login screen and LazyShell built for WASI, and the core
packages to the WA2 services (`wasm-volume --display`), runs in a page
(`tools/wasm/web/`) that Chrome, Edge or Firefox opens headless
(`tools/wasm/host/browser.mjs`: the DevTools protocol, `cdp.mjs`, or
WebDriver BiDi for Firefox, `bidi.mjs`). The compositor draws to the
framebuffer, the page copies its damage to a canvas, and the script logs
in through the browser's own input events (a wrong password, then the
right one) and launches every core app from LazyShell's Start menu,
clicking by the names the guest prints (`UI:RECT`). The judge
(`browser_judge.py`) then reads the console, the driver's report and the
screenshots (`pngstats.py`).

Usage
-----
    python tools/wasm/browser.py                     # build everything, run in Chrome, judge
    python tools/wasm/browser.py --no-build          # run what was built last
    python tools/wasm/browser.py --browser firefox   # chrome (default; else Edge), edge, firefox
    python tools/wasm/browser.py --browser <exe>     # a binary not found (firefox in its name: BiDi)
    python tools/wasm/browser.py --no-sandbox        # a CI runner (no user namespaces)

Each browser's console, report and screenshots go to
`target/wasm-page/<browser>/`.
"""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools" / "wasm"))
sys.path.insert(0, str(ROOT / "tools" / "screenshot"))

import apps  # noqa: E402
import browser_judge  # noqa: E402
import pngstats  # noqa: E402
import packages  # noqa: E402
import programs  # noqa: E402
from run import TARGET, WASM_RUSTFLAGS, check_node, find_node  # noqa: E402

TARGET_DIR = ROOT / "target" / "wasm-page"
KERNEL = TARGET_DIR / TARGET / "debug" / "kernel.wasm"
VOLUME = TARGET_DIR / "volume.img"
DRIVER = ROOT / "tools" / "wasm" / "host" / "browser.mjs"


def build_kernel() -> None:
    """The compositor's kernel for wasm32, in a target dir of its own."""
    env = {k: v for k, v in os.environ.items() if not k.startswith("LAZYOS_")}
    # A desktop's kernel (stage WA3b): the services and the compositor, and
    # no demo clients, the login screen being the first window.
    env["LAZYOS_DESKTOP"] = "1"
    env.setdefault("CARGO_BUILD_JOBS", "6")
    env["CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS"] = WASM_RUSTFLAGS
    command = [
        "cargo", "build", "-p", "kernel", "--target", TARGET,
        "-Zbuild-std=core,alloc", "--target-dir", str(TARGET_DIR),
    ]
    print("building:", " ".join(command), flush=True)
    subprocess.run(command, cwd=ROOT, env=env, check=True)


def build_volume() -> None:
    """The boot volume with the display programs and the core packages,
    its `lazyos.cfg` asking for the label channel: every call the kernel
    refuses a labelled app is a `LABEL:DENY` line, which the judge fails
    on (stage WA4c)."""
    env = {k: v for k, v in os.environ.items() if not k.startswith("LAZYOS_")}
    env["LAZYOS_LABEL_TRACE"] = "1"
    # Where the windows, the start button and the menu rows are (stage
    # WA3b): the steps click them by name.
    env["LAZYOS_UI_PROBE"] = "1"
    env.setdefault("CARGO_BUILD_JOBS", "6")
    command = [
        "cargo", "run", "--quiet", "-p", "build-support-tests", "--bin", "wasm-volume", "--",
        str(VOLUME), str(programs.OUT), "--display", str(packages.OUT), str(apps.RELEASE),
    ]
    print("writing:", " ".join(command), flush=True)
    TARGET_DIR.mkdir(parents=True, exist_ok=True)
    subprocess.run(command, cwd=ROOT, env=env, check=True, stdout=subprocess.DEVNULL)


KINDS = ("chrome", "edge", "firefox")


def kind_of(browser: str | None) -> tuple[str, str | None]:
    """The browser's kind and its binary (None: the driver finds one) from
    `--browser`: a kind's name, or a binary (Firefox if its name says so)."""
    if browser is None or browser in KINDS:
        return browser or "chrome", None
    return ("firefox" if "firefox" in Path(browser).name.lower() else "chrome"), browser


class Run:
    """Where one browser's run leaves its console, report, steps and shots
    (`target/wasm-page/<name>/`, the browser's kind by default)."""

    def __init__(self, name: str) -> None:
        self.dir = TARGET_DIR / name
        self.out = self.dir / "shots"
        self.log = self.dir / "browser.log"
        self.report = self.dir / "report.json"
        self.steps = self.dir / "steps.json"


def drive(node: str, kind: str, binary: str | None, run: Run, sandbox: bool, seconds: int,
          scratch_root: str | None, script: list | None = None) -> None:
    """Run `script` (the judge's by default) in the browser; its profile
    lives in a temporary directory (under `scratch_root` when given)
    removed afterwards."""
    run.out.mkdir(parents=True, exist_ok=True)
    for stale in [run.log, run.report, *(run.out / name for name in browser_judge.SHOTS)]:
        stale.unlink(missing_ok=True)
    steps = browser_judge.SCRIPT if script is None else script
    run.steps.write_text(json.dumps(steps, indent=1), encoding="utf-8")
    with tempfile.TemporaryDirectory(prefix="lazyos-browser-", dir=scratch_root) as scratch:
        command = [
            node, str(DRIVER), "--root", str(ROOT), "--kernel", str(KERNEL),
            "--volume", str(VOLUME), "--script", str(run.steps), "--out", str(run.out),
            "--log", str(run.log), "--report", str(run.report), "--scratch", scratch,
            "--seconds", str(seconds), "--kind", kind,
        ]
        if binary:
            command += ["--browser", binary]
        if not sandbox:
            command.append("--no-sandbox")
        print("driving:", " ".join(command), flush=True)
        # No timeout here: killing node would leave its browser running;
        # the driver times itself out and ends the browser first.
        subprocess.run(command, cwd=ROOT, check=False)


def judge(run: Run) -> list[str]:
    """Every problem the console, the report and the screenshots show."""
    if not run.log.is_file() or not run.report.is_file():
        # The driver says why it stopped early (a browser not found, one
        # that never answered) in the log.
        told = run.log.read_text(encoding="utf-8", errors="replace") if run.log.is_file() else ""
        return [f"the driver left no {run.log.name} or {run.report.name}"] + browser_judge.stop_lines(told)
    problems = browser_judge.judge_log(run.log.read_text(encoding="utf-8", errors="replace"))
    report = json.loads(run.report.read_text(encoding="utf-8"))
    problems += browser_judge.judge_report(report)
    shots = [run.out / name for name in browser_judge.SHOTS]
    for shot in shots:
        if not shot.is_file():
            return problems + [f"no screenshot {shot.name}"]
        _, stats, failures = pngstats.analyse_file(
            str(shot), browser_judge.WIDTH, browser_judge.HEIGHT, 0.5, 16, None
        )
        print(f"  {shot.name}: non-background {stats.get('nonbackground_ratio')}"
              f" colours {stats.get('distinct_colors_q4')}")
        problems += failures
        if "error" in stats:
            return problems
    text = run.log.read_text(encoding="utf-8", errors="replace")
    window = browser_judge.window_rect(text.splitlines(), browser_judge.LOGIN)
    problems += browser_judge.judge_pixels(*(pngstats.decode_png(shot) for shot in shots), window)
    for key, value in browser_judge.summary(report).items():
        print(f"  {key}: {value}")
    memory = browser_judge.app_memory(text)
    for channel, value in memory.items():
        print(f"  memory {channel}: {value}")
    return problems


def main() -> int:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("--node", help="the node binary (default: PATH, then known places)")
    parser.add_argument("--browser",
                        help="chrome (the default; an Edge if no Chrome), edge, firefox,"
                             " or a binary (found in known places when a name)")
    parser.add_argument("--no-build", action="store_true",
                        help="run the kernel, programs and volume built last")
    parser.add_argument("--no-sandbox", action="store_true",
                        help="start the browser without its sandbox (a CI runner)")
    parser.add_argument("--scratch", help="where the browser's profile goes (default: the temp dir)")
    parser.add_argument("--seconds", type=int, default=600,
                        help="give up on the run after this long (default 600; each"
                             " step has its own limit in browser_judge.SCRIPT)")
    args = parser.parse_args()
    node = find_node(args.node)
    check_node(node)
    if not args.no_build:
        build_kernel()
        programs.build(with_apps=True)
        if programs.check(node, with_apps=True):
            return 1
        build_volume()
    for path in (KERNEL, VOLUME):
        if not path.is_file():
            sys.exit(f"{path} does not exist: run without --no-build")
    kind, binary = kind_of(args.browser)
    run = Run(kind)
    drive(node, kind, binary, run, not args.no_sandbox, args.seconds, args.scratch)
    problems = judge(run)
    print(f"log: {run.log}\nshots: {run.out}")
    for problem in problems:
        print(f"error: {problem}", file=sys.stderr)
    print(f"WASM browser ({kind}): " + ("FAIL" if problems else "PASS"))
    return 1 if problems else 0


if __name__ == "__main__":
    raise SystemExit(main())
