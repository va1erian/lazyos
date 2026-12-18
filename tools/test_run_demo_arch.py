#!/usr/bin/env python3
"""Tests for run_demo.py's `--arch` (LAZYOS_ARCH, the target table of
`build_support/target.rs`): the build gets the row it names, and a row
without a kernel backend, or an unknown CPU, stops the run before anything
is built (no QEMU, no build).

Run: python tools/test_run_demo_arch.py
"""

from __future__ import annotations

import io
import os
import sys
import unittest
from contextlib import redirect_stderr
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import run_demo  # noqa: E402
# A module import, so unittest does not collect MainTests a second time here.
import test_run_demo  # noqa: E402


class ArchTests(test_run_demo.RunDemoCase):
    """The faked build and QEMU of `RunDemoCase`."""

    def refused(self, *argv: str) -> str:
        err = io.StringIO()
        with self.assertRaises(SystemExit), redirect_stderr(err), \
                mock.patch.object(run_demo.subprocess, "run") as build:
            run_demo.main(["--image", str(self.image), *argv])
        build.assert_not_called()
        return err.getvalue()

    def test_the_default_row_is_built_without_naming_it(self) -> None:
        # Unset, as `cargo build` and the launcher leave it, so alternating
        # between them does not rerun the image build.
        with mock.patch.dict(os.environ):
            os.environ.pop("LAZYOS_ARCH", None)
            code, _ = self.run_main("--yes")
        self.assertEqual(code, 0)
        self.assertNotIn("LAZYOS_ARCH", self.builds[-1])

    def test_arch_names_the_row(self) -> None:
        code, _ = self.run_main("--arch", "x86_64", "--yes")
        self.assertEqual(code, 0)
        self.assertEqual(self.builds[-1]["LAZYOS_ARCH"], "x86_64")

    def test_a_row_without_a_backend_is_refused_before_the_build(self) -> None:
        message = self.refused("--arch", "aarch64")
        self.assertIn("no aarch64 backend", message)

    def test_an_inherited_switch_is_checked_too(self) -> None:
        with mock.patch.dict(os.environ, {"LAZYOS_ARCH": "wasm32"}):
            message = self.refused()
        # WA1b: the kernel backend exists, an image does not (WA2).
        self.assertIn("no wasm32 image builds yet", message)
        self.assertIn("tools/wasm/run.py", message)

    def test_an_unknown_cpu_is_refused(self) -> None:
        self.assertIn("invalid choice", self.refused("--arch", "sparc"))


if __name__ == "__main__":
    unittest.main()
