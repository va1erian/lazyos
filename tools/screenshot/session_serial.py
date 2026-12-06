"""The serial log of a qemu_session.py run: waiting for markers in it, and
failing a step when a ``--fail-on`` pattern shows up or QEMU exits first."""

from __future__ import annotations

import re
import time
from pathlib import Path

from session_pointer import StepFailed

_POLL_SECONDS = 0.25


class SerialLog:
    """Incremental reader over QEMU's ``-serial file:`` output."""

    def __init__(self, path: Path, fail_on: list[str], exited=lambda: None):
        self.path = path
        self.fail_on = [re.compile(pattern) for pattern in fail_on]
        # QEMU's exit status (``Popen.poll``), None while it runs: a dead
        # QEMU prints nothing more, so a gate fails now, not at its timeout.
        self.exited = exited
        self.final_read = False

    def text(self) -> str:
        try:
            return self.path.read_bytes().decode("utf-8", errors="replace")
        except OSError:
            return ""

    def live_text(self) -> str:
        """[`text`] for a caller that polls it (a probe name's ``UI:`` line):
        once QEMU has exited and the final log was returned, raise instead."""
        status = self.exited()
        if status is not None and self.final_read:
            raise StepFailed(f"QEMU exited (status {status}) while waiting on serial")
        self.final_read = status is not None
        return self.text()

    def size(self) -> int:
        return len(self.text())

    def check_failures(self, text: str) -> None:
        for pattern in self.fail_on:
            match = pattern.search(text)
            if match:
                line = text[text.rfind("\n", 0, match.start()) + 1:].split("\n", 1)[0]
                raise StepFailed(f"--fail-on {pattern.pattern!r} matched: {line.strip()}")

    def wait_for(self, marker: str, timeout: float, regex: bool = False,
                 since: int = 0, occurrence: int = 1) -> float:
        """Block until the ``occurrence``-th ``marker`` appears at/after ``since``.

        Returns the seconds waited; raises :class:`StepFailed` on timeout, when
        QEMU exits, or when a ``--fail-on`` pattern shows up first. ``occurrence`` defaults to
        the first match, so an ``until`` gate (which passes ``since``) is
        unchanged; a caller waits for a later launch by asking for the N-th
        match. Matches are counted non-overlapping from ``since``.
        """
        pattern = re.compile(marker if regex else re.escape(marker))
        begun = time.time()
        deadline = begun + timeout
        while True:
            status = self.exited()  # before the read, so the log is final when it is set
            text = self.text()
            if sum(1 for _ in pattern.finditer(text, since)) >= occurrence:
                return time.time() - begun
            self.check_failures(text)
            waited = repr(marker) if occurrence == 1 else f"{marker!r} occurrence {occurrence}"
            if status is not None:
                raise StepFailed(f"QEMU exited (status {status}) before {waited} on serial")
            if time.time() >= deadline:
                raise StepFailed(f"timed out after {timeout:g}s waiting for {waited} on serial")
            time.sleep(_POLL_SECONDS)

    def nth_match(self, marker: str, regex: bool = False, since: int = 0,
                  occurrence: int = 1) -> re.Match | None:
        """The ``occurrence``-th match of ``marker`` at/after ``since``, if any."""
        pattern = re.compile(marker if regex else re.escape(marker))
        for count, match in enumerate(pattern.finditer(self.text(), since), 1):
            if count == occurrence:
                return match
        return None

    def tail(self, lines: int = 40) -> str:
        return "\n".join(self.text().splitlines()[-lines:])
