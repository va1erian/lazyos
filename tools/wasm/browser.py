#!/usr/bin/env python3
"""Boot the WebAssembly kernel's desktop in a headless browser (stage WA3).

The verification of stage WA3a (docs/arch-abstraction-plan.md): the kernel
built for `wasm32-unknown-unknown` with the compositor
(`LAZYOS_SERVICES=1 LAZYOS_XUID=1`), from a boot volume that adds `xuid`,
`xdemo` and `inputd` to the WA2 services (`wasm-volume --display`), runs
in a page (`tools/wasm/web/`) that Chrome or Edge opens headless
(`tools/wasm/host/browser.mjs`, the DevTools protocol). The compositor
draws to the framebuffer, the page copies its damage to a canvas, and the
script moves the pointer, clicks a demo window and types into it through
the browser's own input events. The judge (`browser_judge.py`) then reads
the console, the driver's report and the screenshots (`pngstats.py`):
the input reached `inputd`, the canvas equals the framebuffer, and the
click changed the window it landed on.

Usage
-----
    python tools/wasm/browser.py                   # build everything, run, judge
    python tools/wasm/browser.py --no-build        # run what was built last
    python tools/wasm/browser.py --browser <exe>   # a Chrome or Edge not found
    python tools/wasm/browser.py --no-sandbox      # a CI runner (no user namespaces)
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

import browser_judge  # noqa: E402
import pngstats  # noqa: E402
import programs  # noqa: E402
from run import TARGET, WASM_RUSTFLAGS, check_node, find_node  # noqa: E402

TARGET_DIR = ROOT / "target" / "wasm-page"
KERNEL = TARGET_DIR / TARGET / "debug" / "kernel.wasm"
VOLUME = TARGET_DIR / "volume.img"
OUT = TARGET_DIR / "shots"
LOG = TARGET_DIR / "browser.log"
REPORT = TARGET_DIR / "report.json"
STEPS = TARGET_DIR / "steps.json"
DRIVER = ROOT / "tools" / "wasm" / "host" / "browser.mjs"


def build_kernel() -> None:
    """The compositor's kernel for wasm32, in a target dir of its own."""
    env = {k: v for k, v in os.environ.items() if not k.startswith("LAZYOS_")}
    env["LAZYOS_SERVICES"] = "1"
    env["LAZYOS_XUID"] = "1"
    env.setdefault("CARGO_BUILD_JOBS", "6")
    env["CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS"] = WASM_RUSTFLAGS
    command = [
        "cargo", "build", "-p", "kernel", "--target", TARGET,
        "-Zbuild-std=core,alloc", "--target-dir", str(TARGET_DIR),
    ]
    print("building:", " ".join(command), flush=True)
    subprocess.run(command, cwd=ROOT, env=env, check=True)


def build_volume() -> None:
    """The boot volume with the display programs."""
    env = dict(os.environ)
    env.setdefault("CARGO_BUILD_JOBS", "6")
    command = [
        "cargo", "run", "--quiet", "-p", "build-support-tests", "--bin", "wasm-volume", "--",
        str(VOLUME), str(programs.OUT), "--display",
    ]
    print("writing:", " ".join(command), flush=True)
    TARGET_DIR.mkdir(parents=True, exist_ok=True)
    subprocess.run(command, cwd=ROOT, env=env, check=True, stdout=subprocess.DEVNULL)


def drive(node: str, browser: str | None, sandbox: bool, seconds: int,
          scratch_root: str | None) -> None:
    """Run the script in the browser; its profile lives in a temporary
    directory (under `scratch_root` when given) removed afterwards."""
    OUT.mkdir(parents=True, exist_ok=True)
    for stale in [LOG, REPORT, *(OUT / name for name in browser_judge.SHOTS)]:
        stale.unlink(missing_ok=True)
    STEPS.write_text(json.dumps(browser_judge.SCRIPT, indent=1), encoding="utf-8")
    with tempfile.TemporaryDirectory(prefix="lazyos-browser-", dir=scratch_root) as scratch:
        command = [
            node, str(DRIVER), "--root", str(ROOT), "--kernel", str(KERNEL),
            "--volume", str(VOLUME), "--script", str(STEPS), "--out", str(OUT),
            "--log", str(LOG), "--report", str(REPORT), "--scratch", scratch,
            "--seconds", str(seconds),
        ]
        if browser:
            command += ["--browser", browser]
        if not sandbox:
            command.append("--no-sandbox")
        print("driving:", " ".join(command), flush=True)
        # No timeout here: killing node would leave its browser running;
        # the driver times itself out and ends the browser first.
        subprocess.run(command, cwd=ROOT, check=False)


def judge() -> list[str]:
    """Every problem the console, the report and the screenshots show."""
    if not LOG.is_file() or not REPORT.is_file():
        return [f"the driver left no {LOG.name} or {REPORT.name}"]
    problems = browser_judge.judge_log(LOG.read_text(encoding="utf-8", errors="replace"))
    report = json.loads(REPORT.read_text(encoding="utf-8"))
    problems += browser_judge.judge_report(report)
    shots = [OUT / name for name in browser_judge.SHOTS]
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
    problems += browser_judge.judge_pixels(*(pngstats.decode_png(shot) for shot in shots))
    for key, value in browser_judge.summary(report).items():
        print(f"  {key}: {value}")
    return problems


def main() -> int:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("--node", help="the node binary (default: PATH, then known places)")
    parser.add_argument("--browser", help="the Chrome or Edge binary (default: known places)")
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
        programs.build()
        if programs.check(node):
            return 1
        build_volume()
    for path in (KERNEL, VOLUME):
        if not path.is_file():
            sys.exit(f"{path} does not exist: run without --no-build")
    drive(node, args.browser, not args.no_sandbox, args.seconds, args.scratch)
    problems = judge()
    print(f"log: {LOG}\nshots: {OUT}")
    for problem in problems:
        print(f"error: {problem}", file=sys.stderr)
    print("WASM browser: " + ("FAIL" if problems else "PASS"))
    return 1 if problems else 0


if __name__ == "__main__":
    raise SystemExit(main())
