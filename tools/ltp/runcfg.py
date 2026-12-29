"""The runner's configuration block, rewritten inside a built disk image.

`run.cfg` tells the in-guest runner (`ltprun`) which lines of `tests.list` to
run. It is exactly one filesystem block that starts with a magic line, so the
host can find it in the image and overwrite it where it lies: every shard, and
every boot after a crash, uses the same image without a rebuild.
"""

from __future__ import annotations

import mmap
from pathlib import Path

BLOCK = 4096
MAGIC = b"lazyos-ltp-run-cfg 5d0c1f6e-8a3b-4e57-9d21-c07b6f1e42aa\n"

Ranges = list[tuple[int, int]]


def ranges(lines: list[int]) -> Ranges:
    """`lines` as sorted inclusive ranges."""
    out: Ranges = []
    for line in sorted(set(lines)):
        if out and line == out[-1][1] + 1:
            out[-1] = (out[-1][0], line)
        else:
            out.append((line, line))
    return out


def block(lines: list[int], limit: int) -> bytes:
    """The configuration block that runs `lines` with `limit` seconds each."""
    pick = ",".join(str(a) if a == b else f"{a}-{b}" for a, b in ranges(lines))
    text = MAGIC + f"pick={pick}\nlimit={limit}\n".encode()
    if len(text) > BLOCK:
        raise ValueError(f"{len(lines)} scattered tests do not fit one block; use fewer per boot")
    return text.ljust(BLOCK, b"\n")


def find(image: Path) -> int:
    """The block's offset in `image`; an error unless there is exactly one."""
    with image.open("rb") as handle, \
            mmap.mmap(handle.fileno(), 0, access=mmap.ACCESS_READ) as data:
        at = data.find(MAGIC)
        if at < 0:
            raise ValueError(f"{image} has no LTP configuration (built without LAZYOS_LTP=1?)")
        if data.find(MAGIC, at + 1) >= 0:
            raise ValueError(f"{image} has more than one LTP configuration")
    if at % 512:
        raise ValueError(f"{image}: the LTP configuration is not at the start of a block")
    return at


def write(image: Path, offset: int, lines: list[int], limit: int) -> None:
    """Overwrite the block at `offset`."""
    with image.open("r+b") as handle:
        handle.seek(offset)
        if handle.read(len(MAGIC)) != MAGIC:
            raise ValueError(f"{image}: no LTP configuration at {offset}")
        handle.seek(offset)
        handle.write(block(lines, limit))
