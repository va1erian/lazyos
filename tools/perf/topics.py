"""Topic delivery figures from `msgbench`'s topic pass (issue #1047).

`msgbench` prints, for each burst size B and subscriber count S:

    PERF:topic_b<B>_s<S>:n=.. p50_us=.. p90_us=.. p99_us=.. max_us=.. mean_us=..
    PERF:topic_tput_b<B>_s<S>:events_per_s=.. delivered=.. dropped=.. stalls=..

The first is publish-to-subscriber latency over every delivered event; the
second is events delivered per second, events the broker dropped (its queue
overflowed) and bursts a subscriber never finished (a lost wake).
"""

from __future__ import annotations

import re

RE_LATENCY = re.compile(
    r"PERF:topic_b(\d+)_s(\d+):n=(\d+) p50_us=([\d.]+) p90_us=([\d.]+) p99_us=([\d.]+) "
    r"max_us=([\d.]+) mean_us=([\d.]+)"
)
RE_TPUT = re.compile(
    r"PERF:topic_tput_b(\d+)_s(\d+):events_per_s=(\d+) delivered=(\d+) dropped=(\d+) stalls=(\d+)"
)


def parse(text: str) -> dict[str, dict]:
    """Every cell as `{"b16_s8": {"p50_us": .., "events_per_s": .., ...}}`."""
    cells: dict[str, dict] = {}
    for match in RE_LATENCY.finditer(text):
        cell = cells.setdefault(f"b{match.group(1)}_s{match.group(2)}", {})
        cell["n"] = int(match.group(3))
        for key, index in (("p50_us", 4), ("p90_us", 5), ("p99_us", 6), ("max_us", 7), ("mean_us", 8)):
            cell[key] = float(match.group(index))
    for match in RE_TPUT.finditer(text):
        cell = cells.setdefault(f"b{match.group(1)}_s{match.group(2)}", {})
        for key, index in (("events_per_s", 3), ("delivered", 4), ("dropped", 5), ("stalls", 6)):
            cell[key] = int(match.group(index))
    return cells


def report_lines(cells: dict[str, dict]) -> list[str]:
    """The report's topic table, or nothing when the pass did not run."""
    if not cells:
        return []
    lines = [
        "",
        "Topic delivery (msgbench's topic pass: bursts of B events to S subscriber processes "
        "through `messengerd`):",
        "",
        "| Burst x subscribers | n | p50 µs | p99 µs | max µs | events/s | dropped | stalls |",
        "|---|---:|---:|---:|---:|---:|---:|---:|",
    ]

    def order(name: str) -> tuple[int, int]:
        burst, subs = name[1:].split("_s")
        return int(subs), int(burst)

    for name in sorted(cells, key=order):
        cell = cells[name]
        burst, subs = order(name)[1], order(name)[0]
        lines.append(
            f"| {burst} x {subs} | {cell.get('n', 0)} | {cell.get('p50_us', 0):.1f} | "
            f"{cell.get('p99_us', 0):.1f} | {cell.get('max_us', 0):.1f} | "
            f"{cell.get('events_per_s', '-')} | {cell.get('dropped', '-')} | {cell.get('stalls', '-')} |"
        )
    return lines


def self_test() -> None:
    text = (
        "PERF:topic_b16_s8:n=640 p50_us=120.5 p90_us=200.0 p99_us=300.1 max_us=400.0 mean_us=130.2\n"
        "PERF:topic_tput_b16_s8:events_per_s=50000 delivered=640 dropped=0 stalls=1\n"
    )
    cells = parse(text)
    assert cells["b16_s8"]["p50_us"] == 120.5
    assert cells["b16_s8"]["stalls"] == 1
    assert any("16 x 8" in line for line in report_lines(cells))


if __name__ == "__main__":
    self_test()
    print("topics: ok")
