#!/usr/bin/env python3
"""Self-test of `programs.py`'s module check: what a program module may
import and must export (stage WA2), and the memory maximum a WASI program
declares (stage WA4b)."""

from __future__ import annotations

import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from programs import (  # noqa: E402
    IMPORTS,
    WASI_MEMORY,
    WASI_MEMORY_MAX,
    WASI_THREADS,
    imported_memory,
    problems_of,
)

GOOD_EXPORTS = [
    {"name": "memory", "kind": "memory"},
    {"name": "_start", "kind": "function"},
]


def module(imports=None, exports=None, path="out/init.wasm") -> dict:
    return {
        "path": path,
        "imports": IMPORTS if imports is None else imports,
        "exports": GOOD_EXPORTS if exports is None else exports,
    }


class ProblemsOf(unittest.TestCase):
    def test_a_program_module_passes(self):
        self.assertEqual(problems_of(module()), [])

    def test_another_import_fails(self):
        extra = IMPORTS + [{"module": "env", "name": "abort", "kind": "function"}]
        found = problems_of(module(imports=extra))
        self.assertEqual(len(found), 1)
        self.assertIn("init: imports", found[0])

    def test_no_import_fails(self):
        self.assertEqual(len(problems_of(module(imports=[]))), 1)

    def test_a_missing_entry_fails(self):
        found = problems_of(module(exports=[{"name": "memory", "kind": "memory"}]))
        self.assertEqual(found, ["init: no function export `_start`"])

    def test_an_imported_memory_fails(self):
        found = problems_of(module(exports=[{"name": "_start", "kind": "function"}]))
        self.assertEqual(found, ["init: no memory export `memory`"])

    def test_an_entry_of_the_wrong_kind_fails(self):
        exports = [{"name": "memory", "kind": "memory"}, {"name": "_start", "kind": "global"}]
        self.assertEqual(len(problems_of(module(exports=exports))), 1)


def wasi(*functions: str) -> list[dict]:
    return [WASI_MEMORY] + [
        {"module": "wasi_snapshot_preview1", "name": name, "kind": "function"}
        for name in functions
    ]


def leb(value: int) -> bytes:
    out = bytearray()
    while True:
        byte, value = value & 0x7F, value >> 7
        out.append(byte | (0x80 if value else 0))
        if not value:
            return bytes(out)


def wasm_importing_memory(maximum: int | None, before: bool = True) -> bytes:
    """A module importing a function (when `before`) then `env.memory` of
    17 pages up to `maximum` (none: no maximum)."""
    name = lambda text: leb(len(text)) + text.encode()  # noqa: E731
    entries = []
    if before:
        entries.append(name("wasi_snapshot_preview1") + name("fd_write") + b"\x00\x00")
    limits = b"\x02" + leb(17) if maximum is None else b"\x03" + leb(17) + leb(maximum)
    entries.append(name("env") + name("memory") + b"\x02" + limits)
    body = leb(len(entries)) + b"".join(entries)
    types = b"\x01\x60\x00\x00"
    return (b"\0asm\x01\0\0\0" + b"\x01" + leb(len(types)) + types
            + b"\x02" + leb(len(body)) + body)


class WasiProblems(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)
        self.path = Path(self.dir.name) / "stdcheck.wasm"
        self.path.write_bytes(wasm_importing_memory(WASI_MEMORY_MAX // 65536))

    def check(self, imports):
        return problems_of(module(imports=imports, path=str(self.path)))

    def test_the_memory_limits_are_read(self):
        self.assertEqual(imported_memory(wasm_importing_memory(4096)), (17, 4096))
        self.assertEqual(imported_memory(wasm_importing_memory(300, before=False)), (17, 300))
        self.assertEqual(imported_memory(wasm_importing_memory(None)), (17, None))

    def test_a_maximum_past_an_apps_fails(self):
        for maximum in (WASI_MEMORY_MAX // 65536 + 1, 16_384, None):
            self.path.write_bytes(wasm_importing_memory(maximum))
            found = self.check(wasi("fd_write"))
            self.assertEqual(len(found), 1, (maximum, found))

    def test_a_wasi_program_passes(self):
        self.assertEqual(self.check(wasi("fd_write", "proc_exit") + [WASI_THREADS]), [])

    def test_the_gate_may_sit_beside_wasi(self):
        self.assertEqual(self.check(wasi("fd_write") + IMPORTS), [])

    def test_another_module_fails(self):
        extra = wasi("fd_write") + [{"module": "env", "name": "abort", "kind": "function"}]
        self.assertEqual(len(self.check(extra)), 1)

    def test_a_wasi_program_imports_its_memory(self):
        found = self.check(wasi("fd_write")[1:])
        self.assertEqual(found, ["stdcheck: a WASI program that does not import env.memory"])

    def test_a_native_program_may_not_import_wasi(self):
        self.assertEqual(len(problems_of(module(imports=wasi("fd_write")))), 1)


if __name__ == "__main__":
    unittest.main()
