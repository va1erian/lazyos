"""Judge LTP runs: parse the runner's serial lines, name each test's outcome,
and compare a run with the committed expectations (`expected.tsv`)."""

from __future__ import annotations

import re
from dataclasses import dataclass, field

import testlist

PASS, FAIL, BROK, WARN, CONF = "PASS", "FAIL", "BROK", "WARN", "CONF"
TIMEOUT, SIGNAL, NOEXEC = "TIMEOUT", "SIGNAL", "NOEXEC"
HANG, CRASH, NOTBUILT, FLAKY = "HANG", "CRASH", "NOTBUILT", "FLAKY"
#: The kernel itself failed: never acceptable as a new result, whatever the test did before.
KERNEL_FAILURES = (HANG, CRASH)
STATUSES = (PASS, FAIL, BROK, WARN, CONF, TIMEOUT, SIGNAL, NOEXEC, HANG, CRASH, NOTBUILT, FLAKY)

NOTE_CHARS = 150

_BEGIN = re.compile(r"LTP:BEGIN:(\d+):(\S+)")
_LOG = re.compile(r"LTP:LOG:(\d+):(.*)")
_END = re.compile(
    r"LTP:END:(\d+):(\S+):rc=(-?\d+):sig=(\d+):timeout=([01]):ms=(\d+)")
_STUCK = re.compile(r"LTP:STUCK:(\d+):(\S+)")
#: The kernel's own last words (`kernel/src/main.rs`).
_PANIC = re.compile(r"LazyOS PANIC: (.*)")


@dataclass
class Result:
    status: str
    note: str = ""
    ms: int = 0


@dataclass
class Boot:
    """What one guest's serial log says so far."""

    results: dict[int, Result] = field(default_factory=dict)
    #: The test begun and not ended.
    running: int | None = None
    #: The last test that ended: what the guest was cleaning up after.
    last: int | None = None
    ready: bool = False
    done: bool = False
    stuck: bool = False
    panic: str = ""
    error: str = ""

    def progress(self) -> tuple[bool, int | None, int]:
        """What changes whenever the runner gets anywhere."""
        return self.ready, self.running, len(self.results)


def status_of(name: str, rc: int, sig: int, timeout: bool) -> str:
    """The outcome of a test that ended, by its suite's exit-code convention."""
    if timeout:
        return TIMEOUT
    if sig:
        return SIGNAL
    if rc == 0:
        return PASS
    if rc == 127:
        return NOEXEC
    if name.startswith(f"{testlist.POSIX}/"):
        # PTS_FAIL, PTS_UNRESOLVED, PTS_UNSUPPORTED, PTS_UNTESTED.
        return {1: FAIL, 2: BROK, 4: CONF, 5: CONF}.get(rc, BROK)
    # LTP ors its flags together; the most serious one names the result.
    for bit, status in ((2, BROK), (1, FAIL), (32, CONF), (4, WARN)):
        if rc & bit:
            return status
    return BROK


_NOISE = (
    # Addresses, pids and temporary names differ in every run and would make
    # `--update` rewrite notes that did not change.
    (re.compile(r"0x[0-9a-fA-F]{5,}"), "0x.."),
    (re.compile(r"LTP_(\w{3})\w{6}\b"), r"LTP_\1.."),
    (re.compile(r"\[\d\d:\d\d:\d\d\]"), ""),
    (re.compile(r"\bpid[ =:(]*\d+"), "pid .."),
    (re.compile(r"\s+"), " "),
    # Some programs name their source with the build's whole path.
    (re.compile(r"\S*/(?=[\w.-]+\.[ch]:\d)"), ""),
)


def clean_note(text: str) -> str:
    for pattern, replacement in _NOISE:
        text = pattern.sub(replacement, text)
    return text.strip()[:NOTE_CHARS]


def telling(lines: list[str], status: str) -> str:
    """The line that explains `status`: LTP prefixes it (`TFAIL`), and a
    warning often comes first. Its `TINFO` lines explain nothing."""
    lines = [line for line in lines if "TINFO" not in line]
    return next((line for line in lines if f"T{status}" in line), lines[0] if lines else "")


def parse(text: str) -> Boot:
    """Read a serial log, complete or still growing."""
    boot = Boot()
    logs: dict[int, list[str]] = {}
    for line in text.splitlines():
        if match := _BEGIN.search(line):
            boot.running = int(match[1])
        elif match := _LOG.search(line):
            logs.setdefault(int(match[1]), []).append(match[2])
        elif match := _END.search(line):
            number, rc, sig = int(match[1]), int(match[3]), int(match[4])
            status = status_of(match[2], rc, sig, match[5] == "1")
            note = "" if status == PASS else clean_note(telling(logs.get(number, []), status))
            if status == SIGNAL:
                note = f"signal {sig}" + (f"; {note}" if note else "")
            boot.results[number] = Result(status, note, int(match[6]))
            boot.running, boot.last = None, number
        elif _STUCK.search(line):
            boot.stuck = True
        elif "LTP:DONE" in line:
            boot.done = True
        elif "LTP:READY" in line:
            boot.ready = True
        elif "LTP:ERROR:" in line:
            boot.error = line.partition("LTP:ERROR:")[2].strip()
        elif not boot.panic and (match := _PANIC.search(line)):
            boot.panic = clean_note(match[1])
    return boot


def load(text: str) -> dict[str, Result]:
    """Parse a results or expectations file: `test<TAB>status[<TAB>note]`."""
    out = {}
    for number, line in enumerate(text.splitlines(), 1):
        if not line.strip() or line.startswith("#"):
            continue
        name, status, note = (line.split("\t") + ["", ""])[:3]
        if status not in STATUSES:
            raise ValueError(f"line {number}: unknown status {status!r}")
        if name in out:
            raise ValueError(f"line {number}: {name} is listed twice")
        out[name] = Result(status, note)
    return out


def dump(results: dict[str, Result], header: str = "") -> str:
    rows = (f"{name}\t{r.status}" + (f"\t{r.note}" if r.note else "")
            for name, r in sorted(results.items()))
    return header + "\n".join(rows) + "\n"


def regressions(expected: dict[str, Result], actual: dict[str, Result]) -> list[str]:
    """The tests that got worse: an expected `PASS` that did not, or the
    kernel going down where it did not before. A test absent from `actual`
    was not run and is not judged; one absent from `expected` is new."""
    out = []
    for name, result in sorted(actual.items()):
        before = expected.get(name)
        was = before.status if before else None
        if result.status == was or was == FLAKY:
            continue
        if was == PASS or result.status in KERNEL_FAILURES:
            out.append(name)
    return out


def absent(expected: dict[str, Result], names: list[str]) -> list[str]:
    """The tests that have a result on record but were not built this time."""
    built = set(names)
    return [name for name, result in sorted(expected.items())
            if result.status != NOTBUILT and name not in built]


def improvements(expected: dict[str, Result], actual: dict[str, Result]) -> list[str]:
    return [name for name, result in sorted(actual.items())
            if result.status == PASS and name in expected
            and expected[name].status not in (PASS, FLAKY)]


def updated(expected: dict[str, Result], actual: dict[str, Result]) -> dict[str, Result]:
    """`expected` with this run's results: a `FLAKY` entry stays (a person
    decided it), and a note stays while the status does."""
    out = dict(expected)
    for name, result in actual.items():
        before = expected.get(name)
        if before and before.status in (FLAKY, result.status):
            continue
        out[name] = Result(result.status, result.note)
    return out


def counts(results: dict[str, Result]) -> dict[str, dict[str, int]]:
    """`{suite: {status: n}}`."""
    out: dict[str, dict[str, int]] = {}
    for name, result in results.items():
        suite = out.setdefault(name.partition("/")[0], {})
        suite[result.status] = suite.get(result.status, 0) + 1
    return out
