#!/usr/bin/env python3
"""Launcher tests for the CPU an image is built for (the Advanced tab's raw
`LAZYOS_ARCH`, `run_demo.py --arch`, a row of the target table): it reaches
the build environment of every step and run_demo's argv, and a row without a
kernel backend is refused before anything runs. `test_catalog.py` runs these
too.

Run: python tools/lazygui/test_catalog_arch.py
"""

from __future__ import annotations

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import demo_args  # noqa: E402
import lazyos_target  # noqa: E402
from lazygui import arch, catalog  # noqa: E402
from lazygui.testplan import demo_argv, demo_config  # noqa: E402

BASE = {"services": False, "xuid": False, "xui_client": False, "xui_app": "(none)",
        "shellprobe": False, "msgctl": False, "msgrd": False, "busybox": ""}


class ArchTests(unittest.TestCase):
    def test_the_default_adds_nothing(self) -> None:
        self.assertNotIn("LAZYOS_ARCH", catalog.build_env(BASE))
        self.assertNotIn("--arch", demo_argv())
        self.assertNotIn("--arch", demo_argv(arch="  "))

    def test_a_row_reaches_the_build_and_run_demo(self) -> None:
        self.assertEqual(catalog.build_env({**BASE, "arch": "x86_64"})["LAZYOS_ARCH"], "x86_64")
        for skip_build in (True, False):
            argv = demo_argv(skip_build=skip_build, arch="x86_64")
            self.assertEqual(argv[argv.index("--arch") + 1], "x86_64")

    def test_a_row_without_a_backend_is_refused_in_every_mode(self) -> None:
        for mode in ("Interactive demo", "Headless screenshots", "Kernel test suite"):
            for bad in ("aarch64", "wasm32", "sparc"):
                with self.assertRaises(ValueError, msg=f"{mode} {bad}"):
                    catalog.build_plan(demo_config(mode=mode, out="shots", times="2", arch=bad))
        with self.assertRaises(ValueError):
            catalog.build_env({**BASE, "arch": "aarch64"})
        # wasm32's refusal says where its kernel runs instead.
        with self.assertRaisesRegex(ValueError, r"tools/wasm/run\.py.*tools/wasm/browser\.py"):
            catalog.build_env({**BASE, "arch": "wasm32"})

    def test_the_choices_are_the_table_and_run_demo_takes_them(self) -> None:
        self.assertEqual(arch.CHOICES, ["", *lazyos_target.names()])
        parser = demo_args.make_parser("test", Path("img"))
        for name in lazyos_target.names():
            args, _ = parser.parse_known_args(["--arch", name])
            self.assertEqual(args.arch, name)


if __name__ == "__main__":
    unittest.main()
