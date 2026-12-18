#!/usr/bin/env python3
"""Self-test of `programs.py`'s module check: what a program module may
import and must export (stage WA2)."""

from __future__ import annotations

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from programs import IMPORTS, WASI_MEMORY, WASI_THREADS, problems_of  # noqa: E402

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


class WasiProblems(unittest.TestCase):
    def check(self, imports):
        return problems_of(module(imports=imports, path="out/stdcheck.wasm"))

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
