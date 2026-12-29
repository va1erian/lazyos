#!/usr/bin/env python3
"""Run the Linux Test Project on LazyOS and compare with the expected results.

    python tools/ltp/run.py --smoke                 # what passes today: must still pass
    python tools/ltp/run.py                         # everything
    python tools/ltp/run.py --only 'syscalls/pipe*' # some tests, with their output's first line
    python tools/ltp/run.py --update                # everything, then rewrite expected.tsv

Builds the tests (`build.py`), the runner and one image, then boots it as often
as needed: `--jobs` guests side by side, `--chunk` tests per boot, and a new boot
after a test that takes the guest down. The exit status is 1 when a test that
passed no longer does, or takes the kernel down where it did not; such a test
runs a second time first, on a guest of its own with twice the time, and that
result counts. Results go to `target/ltp/results.tsv` and
`target/ltp/report.md`, each boot's serial log to `target/ltp/logs/`.
"""

from __future__ import annotations

import argparse
import fnmatch
import os
import shutil
import subprocess
import sys
import threading
import time
from dataclasses import dataclass, field, replace
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
sys.path.insert(0, str(HERE))
import build  # noqa: E402
import guest  # noqa: E402
import judge  # noqa: E402

EXPECTED = HERE / "expected.tsv"
OUT = ROOT / "target" / "ltp"
IMAGE = OUT / "lazyos-ltp.img"
#: The image's own test list: the staged one may have been rebuilt since.
LIST = OUT / "lazyos-ltp.list"
RUNNER = ROOT / "target" / "abi" / "fixtures" / "ltprun.elf"
BUSYBOX = ("tools/abi/busybox", "target/abi/busybox/busybox")

#: The line numbers of a chunk must fit the image's one-block configuration.
MAX_CHUNK = 500

HEADER = """\
# What every LTP test does on LazyOS: test<TAB>status[<TAB>what it said].
# Written by `python tools/ltp/run.py --update`; statuses and rules: README.md.
"""


def tests() -> list[str]:
    """The staged tests' names, in the runner's line order."""
    text = LIST.read_text("utf-8")
    return [line.partition("\t")[0] for line in text.splitlines()]


def build_runner() -> bool:
    # A build that fails must not leave an earlier runner to be taken for it.
    RUNNER.unlink(missing_ok=True)
    subprocess.run([sys.executable, str(ROOT / "tools" / "abi" / "build.py")],
                   cwd=ROOT, stdout=subprocess.DEVNULL)
    return RUNNER.is_file()


def build_image() -> bool:
    """The image with the runner as `abi-init` and the staged tree."""
    used = sum(path.stat().st_size for path in build.STAGE.rglob("*") if path.is_file())
    env = {key: value for key, value in os.environ.items() if not key.startswith("LAZYOS_")}
    env |= {"LAZYOS_LTP": "1", "LAZYOS_INIT": str(RUNNER), "LAZYOS_RESET_OS": "1",
            "LAZYOS_OS_SIZE": f"{(used >> 20) * 5 // 4 + 192}M"}
    env.setdefault("CARGO_BUILD_JOBS", "6")
    # LTP runs shell commands (`cp` for its data files); the expectations are
    # with the pinned BusyBox, which `build_runner` provides where it can.
    shell = next((ROOT / name for name in BUSYBOX if (ROOT / name).is_file()), None)
    if shell:
        env["LAZYOS_BUSYBOX"] = str(shell)
    else:
        print("ltp: no BusyBox: tests that run a command will not match expected.tsv",
              file=sys.stderr)
    if subprocess.run(["cargo", "build"], cwd=ROOT, env=env).returncode != 0:
        return False
    shutil.copyfile(ROOT / "target" / "lazyos.img", IMAGE)
    shutil.copyfile(build.STAGE / "tests.list", LIST)
    return True


def choose(names: list[str], expected: dict[str, judge.Result],
           args: argparse.Namespace) -> list[int]:
    """The 1-based list lines the options ask for."""
    lines = []
    for line, name in enumerate(names, 1):
        if args.only and not any(fnmatch.fnmatch(name, pattern) for pattern in args.only):
            continue
        if args.smoke and (name not in expected or expected[name].status != judge.PASS):
            continue
        lines.append(line)
    return lines


class Progress:
    """Collects results from the guests' threads and prints them as they come."""

    def __init__(self, names: list[str], total: int, verbose: bool):
        self.names, self.total, self.verbose = names, total, verbose
        self.results: dict[str, judge.Result] = {}
        self.started = time.monotonic()
        self.lock = threading.Lock()

    def __call__(self, line: int, result: judge.Result) -> None:
        with self.lock:
            name = self.names[line - 1]
            self.results[name] = result
            if self.verbose or result.status in judge.KERNEL_FAILURES:
                print(f"{result.status:8}{name}  {result.note}", flush=True)
            if len(self.results) % 100 == 0:
                spent = time.monotonic() - self.started
                print(f"ltp: {len(self.results)}/{self.total} in {spent:.0f} s", flush=True)


@dataclass
class Outcome:
    """A run's results; `error` when a guest could not run tests and ended it."""

    results: dict[str, judge.Result]
    worse: list[str] = field(default_factory=list)
    flaky: list[str] = field(default_factory=list)
    error: str = ""


def execute(names: list[str], lines: list[int], options: guest.Options,
            expected: dict[str, judge.Result], retry: bool) -> Outcome:
    """Run the tests, then the regressed ones once more."""
    progress = Progress(names, len(lines), verbose=len(lines) <= 200)
    outcome = Outcome(progress.results)
    try:
        guest.run(lines, options, progress)
        outcome.worse = judge.regressions(expected, progress.results)
        # A guest that went down did go down, whatever a second run says.
        again = [name for name in outcome.worse
                 if progress.results[name].status not in judge.KERNEL_FAILURES]
        if not again or not retry:
            return outcome
        print(f"ltp: {len(again)} regressed; running them once more", flush=True)
        second = Progress(names, len(again), verbose=True)
        # Alone in its guest and with twice the time: a slow test on a busy
        # host is not a regression.
        alone = replace(options, chunk=1, limit=2 * options.limit, logs=options.logs / "retry")
        guest.run([names.index(name) + 1 for name in again], alone, second)
        still = judge.regressions(expected, second.results)
        outcome.flaky = [name for name in again if name not in still]
        outcome.worse = [name for name in outcome.worse if name not in outcome.flaky]
        outcome.results.update(second.results)
    except guest.GuestError as error:
        outcome.error = str(error)
    return outcome


def report(outcome: Outcome, better: list[str], expected: dict[str, judge.Result]) -> str:
    """The run as Markdown."""
    results = outcome.results
    totals = judge.counts(results)
    statuses = [s for s in judge.STATUSES if any(s in suite for suite in totals.values())]
    out = ["# LTP on LazyOS", "", "| Suite | " + " | ".join(statuses) + " |",
           "|---|" + "---|" * len(statuses)]
    out += [f"| {suite} | " + " | ".join(str(count.get(s, 0)) for s in statuses) + " |"
            for suite, count in sorted(totals.items())]
    for title, names in (("Regressions", outcome.worse), ("Now passing (run --update)", better),
                         ("Failed once, passed on a second guest", outcome.flaky)):
        if names:
            out += ["", f"## {title}", ""]
            for name in names:
                was = expected[name].status if name in expected else "new"
                now = results[name]
                out.append(f"- `{name}`: {was} -> {now.status} {now.note}".rstrip())
    return "\n".join(out) + "\n"


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--only", action="append", metavar="GLOB",
                        help="only tests whose name matches (repeatable)")
    parser.add_argument("--smoke", action="store_true", help="only the tests expected to pass")
    parser.add_argument("--update", action="store_true",
                        help="write the results into expected.tsv")
    parser.add_argument("--jobs", type=int, default=1, help="guests side by side (default 1)")
    parser.add_argument("--chunk", type=int, default=100, choices=range(1, MAX_CHUNK + 1),
                        metavar="N", help=f"tests per boot (default 100, at most {MAX_CHUNK})")
    parser.add_argument("--limit", type=int, default=30, help="seconds per test (default 30)")
    parser.add_argument("--memory", default="1G", help="RAM per guest (default 1G)")
    parser.add_argument("--accel", default="auto", choices=["auto", "none", "tcg", "whpx", "kvm"])
    parser.add_argument("--no-build", action="store_true", help="run the image built last")
    parser.add_argument("--no-retry", action="store_true",
                        help="do not run a regressed test a second time")
    return parser.parse_args()


def main() -> int:
    args = parse_args()
    if not args.no_build:
        if not build.ensure() or not build_runner() or not build_image():
            print("ltp: nothing to run: the build failed", file=sys.stderr)
            return 2
    if not IMAGE.is_file():
        print("ltp: no image; run without --no-build", file=sys.stderr)
        return 2
    names = tests()
    expected = judge.load(EXPECTED.read_text("utf-8")) if EXPECTED.is_file() else {}
    # A few tests say nothing about the rest, so only a whole update drops rows.
    lost = [] if args.only else judge.absent(expected, names)
    if lost and (args.smoke or not args.update):
        print(f"ltp: expected.tsv has tests this build does not: {', '.join(lost)}",
              file=sys.stderr)
        return 2
    for name in lost:
        del expected[name]
    lines = choose(names, expected, args)
    if not lines:
        print("ltp: no test matches", file=sys.stderr)
        return 2
    logs = OUT / "logs"
    shutil.rmtree(logs, ignore_errors=True)
    options = guest.Options(IMAGE, logs, args.limit, args.jobs, args.chunk, args.accel,
                            args.memory)
    outcome = execute(names, lines, options, expected, retry=not args.no_retry)
    results = outcome.results
    if not args.only and not args.smoke and not outcome.error and build.NOT_BUILT.is_file():
        for line in build.NOT_BUILT.read_text("utf-8").splitlines():
            name, _, why = line.partition("\t")
            results.setdefault(name, judge.Result(judge.NOTBUILT, why))
    better = judge.improvements(expected, results)
    (OUT / "results.tsv").write_text(judge.dump(results), "utf-8")
    (OUT / "times.tsv").write_text(
        "".join(f"{r.ms}\t{name}\n" for name, r in
                sorted(results.items(), key=lambda item: -item[1].ms)), "utf-8")
    text = report(outcome, better, expected)
    (OUT / "report.md").write_text(text, "utf-8")
    print(text)
    if outcome.error:
        print(f"ltp: a guest cannot run tests: {outcome.error} (see {logs})", file=sys.stderr)
        return 2
    if args.update:
        EXPECTED.write_text(judge.dump(judge.updated(expected, results), HEADER), "utf-8",
                            newline="\n")
        print(f"ltp: {EXPECTED.relative_to(ROOT)} updated")
        return 0
    return 1 if outcome.worse else 0


if __name__ == "__main__":
    raise SystemExit(main())
