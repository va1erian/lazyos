"""Run lists of LTP tests in QEMU guests: one boot per chunk, a new boot after
a test that takes the guest down, several guests side by side."""

from __future__ import annotations

import concurrent.futures
import queue
import shutil
import subprocess
import sys
import threading
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Callable

import judge
import runcfg

ROOT = Path(__file__).resolve().parents[2]
sys.path.append(str(ROOT / "tools" / "screenshot"))
import qemu_qmp  # noqa: E402

#: Seconds between two looks at the serial log.
LOOK = 0.5
#: Seconds a boot may take to reach the runner, and what a test may take past
#: its limit (the runner's own kill and reap, on a slow host) before the guest
#: counts as hung.
BOOT_SECONDS = 240
GRACE_SECONDS = 60
#: Boots in a row that never reach the runner before a chunk is given up.
BOOT_TRIES = 3

Report = Callable[[int, judge.Result], None]


class GuestError(Exception):
    """The guest never ran the tests: the image, not a test, is at fault."""


@dataclass
class Options:
    image: Path
    logs: Path
    limit: int = 30
    jobs: int = 1
    chunk: int = 100
    accel: str = "auto"
    memory: str = "1G"


def missing_result(boot: judge.Boot, waited_out: bool) -> judge.Result:
    """The outcome of the test a guest never finished."""
    if boot.panic:
        return judge.Result(judge.CRASH, boot.panic)
    if boot.stuck:
        return judge.Result(judge.HANG, "SIGKILL did not end it")
    if waited_out:
        return judge.Result(judge.HANG, "the guest stopped responding")
    return judge.Result(judge.CRASH, "the guest or the runner ended")


class Worker:
    """One guest at a time, on a private copy of the image."""

    def __init__(self, index: int, options: Options, report: Report, stop: threading.Event):
        self.stop = stop
        self.options = options
        self.report = report
        self.index = index
        self.boots = 0
        self.image = options.logs / f"guest{index}.img"
        self.offset = runcfg.find(options.image)
        try:
            shutil.copyfile(options.image, self.image)
        except OSError as error:
            self.close()
            raise GuestError(f"no copy of the image: {error}") from error
        self.qemu = qemu_qmp.find_qemu(None)
        self.accel = qemu_qmp.accel_args(options.accel, self.qemu)

    def close(self) -> None:
        self.image.unlink(missing_ok=True)

    def run(self, lines: list[int]) -> None:
        """Run every test of `lines`, over as many boots as that takes."""
        left = list(lines)
        failed_boots = 0
        while left and not self.stop.is_set():
            boot, waited_out = self.boot(left)
            if self.stop.is_set():
                return
            if not boot.ready:
                failed_boots += 1
                if failed_boots == BOOT_TRIES:
                    raise GuestError(boot.error or boot.panic or "the runner never started")
                continue
            failed_boots = 0
            finished = set(boot.results)
            blamed = boot.running if boot.running is not None else boot.last
            if boot.error or blamed is None:
                raise GuestError(boot.error or "the guest ran no test")
            if not boot.done:
                # Between two tests it is the one just ended: its clean-up was going on.
                self.report(blamed, missing_result(boot, waited_out))
                finished.add(blamed)
            left = [line for line in left if line not in finished]

    def boot(self, lines: list[int]) -> tuple[judge.Boot, bool]:
        """One boot over `lines`: its log's reading, and whether it went silent."""
        self.boots += 1
        serial = self.options.logs / f"serial-{self.index}-{self.boots:03}.log"
        serial.unlink(missing_ok=True)
        runcfg.write(self.image, self.offset, lines, self.options.limit)
        # -snapshot: what the tests write is thrown away with the guest, so each
        # boot starts from the image as built.
        command = qemu_qmp.build_qemu_command(
            self.qemu, str(self.image), qemu_qmp.free_port(), serial, self.options.memory,
            [*self.accel, "-snapshot"])
        guest = subprocess.Popen(command, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            return self.follow(guest, serial)
        finally:
            guest.kill()
            guest.wait()

    def follow(self, guest: subprocess.Popen, serial: Path) -> tuple[judge.Boot, bool]:
        """Read the log as it grows, reporting each result once."""
        reported: set[int] = set()
        size, changed = 0, time.monotonic()
        boot = judge.Boot()
        while True:
            ended = guest.poll() is not None
            now = serial.stat().st_size if serial.is_file() else 0
            if now != size:
                size, before = now, boot
                boot = judge.parse(serial.read_text("utf-8", errors="replace"))
                # Only the runner's lines count: the kernel goes on printing
                # its own while no test can.
                if boot.progress() != before.progress():
                    changed = time.monotonic()
                for line, result in boot.results.items():
                    if line not in reported:
                        reported.add(line)
                        self.report(line, result)
            if boot.done or boot.stuck or boot.panic or boot.error or ended or self.stop.is_set():
                return boot, False
            patience = self.options.limit + GRACE_SECONDS if boot.ready else BOOT_SECONDS
            if time.monotonic() - changed > patience:
                return boot, True
            time.sleep(LOOK)


def spread(lines: list[int], size: int) -> list[list[int]]:
    """`lines` dealt into chunks of at most `size`. Neighbours go to different
    chunks: a family that runs into the time limit together shares the wait."""
    count = -(-len(lines) // size)
    return [lines[first::count] for first in range(count)]


def run(lines: list[int], options: Options, report: Report) -> None:
    """Run the tests on `options.jobs` guests; `report` gets each result, from
    any thread. Raises `GuestError` when a guest cannot run tests at all, which
    also ends the others, as an interrupt does."""
    options.logs.mkdir(parents=True, exist_ok=True)
    chunks: queue.SimpleQueue[list[int]] = queue.SimpleQueue()
    count = 0
    for chunk in spread(lines, options.chunk):
        chunks.put(chunk)
        count += 1

    stop = threading.Event()

    def work(index: int) -> None:
        worker = Worker(index, options, report, stop)
        try:
            while not stop.is_set():
                worker.run(chunks.get_nowait())
        except queue.Empty:
            pass
        finally:
            worker.close()

    jobs = max(1, min(options.jobs, count))
    with concurrent.futures.ThreadPoolExecutor(jobs) as pool:
        try:
            for future in concurrent.futures.as_completed(
                    [pool.submit(work, index) for index in range(jobs)]):
                future.result()
        except BaseException:
            stop.set()
            raise
