"""The `facade` rule of check_leaks.py: neutral kernel code that reaches a
backend module through the facade.

`kernel/src/arch/mod.rs` and `kernel/src/platform/mod.rs` re-export their
backend whole (`pub use x86_64::*`, `pub use pc::*`), so `crate::arch::msr`
compiles from anywhere although `msr` is the x86 backend's own module, not a
seam. The `backend` rule only sees the backend's path
(`arch::x86_64::..`); this one sees the reach-through: a path
`arch::<module>` or `platform::<module>`, or a `use` group
`arch::{.., <module>, ..}`, naming a module that is not a seam.

The seams are those of docs/arch-abstraction-plan.md section 3.2 that a
stage has built (A1 to A5, plus the review's `psabi`, plus A6's timer,
interrupt controller, port I/O, bus, power and boot hand-off, plus A7's
CPUs, `smp`). The x86-64 mechanism behind `smp` (`mp`, `lapic`, `percpu`,
`nmi`, `gdt`) is the backend's modules and counts; the `syscall` gate is
`trap::syscall` since A7, inside the `trap` seam.
"""

from __future__ import annotations

import re
from pathlib import Path

# Plan section 3.2, the seams built so far, by the module that carries them.
ARCH_SEAMS = frozenset({
    "irq",  # S1 interrupt mask
    "time",  # S2 time
    "cpu",  # S3 CPU-local, S14 hardware random and identity
    "layout",  # S5 addresses and layout
    "aspace",  # S6 address space (its raw `entry` is the `backend` rule's)
    "trap",  # S7 traps
    "exec",  # S7 execution
    "fpu",  # S7 FP state
    "tls",  # S7 thread pointer
    "psabi",  # S8 the CPU's psABI, shared by the personalities
    "timer",  # A6 the tick and the deadline timer
    "smp",  # S13 CPUs (A7)
})
# The machine's seams: these modules, and the free functions of
# `platform/mod.rs`'s backend (`init`, `window_poll`, `tick_poll`,
# `wall_clock`, `set_wall_clock`), which this rule does not match.
PLATFORM_SEAMS = frozenset({
    "bus",  # S11 PCI configuration access
    "handoff",  # S12 boot hand-off
    "irq",  # S10 interrupt controller
    "pio",  # S11 port I/O
    "power",  # A6 reset and power-off
})

# What the backends export (`pub mod` in their `mod.rs`); the self-test
# holds these lists to the tree.
ARCH_MODULES = frozenset({
    "aspace", "cpu", "cpufreq", "event_timer", "exec", "fault", "fault_report",
    "fault_storm", "fpu", "gdt", "gsgate", "idt", "io", "ioapic", "irq", "irq_stubs",
    "irqchip", "kernel_fault_report", "lapic", "layout", "mp", "msi_stubs", "msr",
    "nmi", "pagewalk", "percpu", "probe", "psabi", "smp", "spurious_fault",
    "string_io", "tick_source", "tick_timer", "time", "timer", "timer_cal", "tls",
    "trap",
})
PLATFORM_MODULES = frozenset({
    "acpi_sleep", "acpi_tables", "bus", "handoff", "irq", "pic", "pio", "pit", "power",
    "raw_serial", "refclock", "rtc",
})

ARCH_BACKEND = ARCH_MODULES - ARCH_SEAMS
PLATFORM_BACKEND = PLATFORM_MODULES - PLATFORM_SEAMS
BACKEND = {"arch": ARCH_BACKEND, "platform": PLATFORM_BACKEND}


def _alternation(names: frozenset[str]) -> str:
    return "|".join(sorted(names, key=len, reverse=True))


# `arch::<module>` not preceded by another path segment than `crate`/`self`
# (so not `core::arch::..`), and not the backend path, which is `backend`'s.
PREFIX = r"(?<![\w:])(?:crate::|self::|(?:super::)+)?"
PATH = re.compile(
    PREFIX
    + r"(?:arch::(?P<arch>%s)|platform::(?P<platform>%s))\b"
    % (_alternation(ARCH_BACKEND), _alternation(PLATFORM_BACKEND))
)
GROUP = re.compile(PREFIX + r"(?P<facade>arch|platform)::\{")
# `use crate::arch::*`: every backend module at once; one hit.
GLOB = re.compile(PREFIX + r"(?:arch|platform)::\*")
IDENT = re.compile(r"[A-Za-z_]\w*")


def backend_modules(mod_rs: Path) -> set[str]:
    """The `pub mod` names of a backend's `mod.rs`."""
    text = mod_rs.read_text(encoding="utf-8")
    return set(re.findall(r"^pub(?:\([^)]*\))?\s+mod\s+(\w+);", text, re.MULTILINE))


class Scanner:
    """Counts facade hits line by line; a `use` group may span lines."""

    def __init__(self) -> None:
        self.facade: str | None = None  # the group being read, if any
        self.depth = 0
        self.item_start = False
        self.attr_depth = 0  # inside `#[..]` in a group, its bracket depth

    def line(self, code: str) -> int:
        hits = len(PATH.findall(code)) + len(GLOB.findall(code))
        at = 0
        if self.facade is None:
            match = GROUP.search(code)
            if match is None:
                return hits
            self.facade, self.depth, self.item_start = match["facade"], 1, True
            at = match.end()
        while True:
            hits += self._group(code, at)
            if self.facade is not None:
                return hits
            # A second group on the same line.
            match = GROUP.search(code, self._end)
            if match is None:
                return hits
            self.facade, self.depth, self.item_start = match["facade"], 1, True
            at = match.end()

    def _group(self, code: str, at: int) -> int:
        """Read the open group from `at`; count its top-level backend items."""
        hits = 0
        while at < len(code):
            char = code[at]
            if self.attr_depth:
                # An attribute (`#[cfg(..)]`), which may span lines: its
                # words are not items, and the item after it still counts.
                self.attr_depth += {"[": 1, "]": -1}.get(char, 0)
                at += 1
                continue
            if char == "#" and code.startswith("[", at + 1):
                self.attr_depth = 1
                at += 2
                continue
            if char == "{":
                self.depth += 1
                self.item_start = self.depth == 1
            elif char == "}":
                self.depth -= 1
                if self.depth == 0:
                    self.facade = None
                    self._end = at + 1
                    return hits
            elif char == ",":
                self.item_start = self.depth == 1
            elif self.item_start and (char.isalpha() or char == "_"):
                word = IDENT.match(code, at)
                assert word is not None
                if word.group() in BACKEND[self.facade]:
                    hits += 1
                self.item_start = False
                at = word.end()
                continue
            at += 1
        self._end = len(code)
        return hits
