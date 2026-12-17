#!/usr/bin/env python3
"""Portable mode of the third-party recipes (docs/arch-abstraction-plan.md,
A8): a target table row with `portable = true` builds OpenSSL without its
assembly, JavaScriptCore's C loop with no JIT and simdutf's scalar fallback
only, and x86-64 keeps exactly the flags it had (the cache keys of the
bundle and the configure stamps are those strings, so a change would rebuild
WebKit for nothing).

These tests only compute command lines: nothing is configured or built.
"""

from __future__ import annotations

import importlib.util
import sys
import unittest
from pathlib import Path
from unittest import mock

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import recipes  # noqa: E402,F401  (registers every recipe; puts tools/jsc on the path)
import lazyos_target  # noqa: E402
import port_cmake  # noqa: E402
import recipes_net  # noqa: E402
import toolenv  # noqa: E402

X86 = lazyos_target.find("x86_64")
AARCH64 = lazyos_target.find("aarch64")
WASM = lazyos_target.find("wasm32")


def jsc_webkit():
    """tools/jsc/webkit.py (its module name would clash with a `webkit` package)."""
    spec = importlib.util.spec_from_file_location("jsc_webkit", HERE.parent / "jsc" / "webkit.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class X86Unchanged(unittest.TestCase):
    """The x86-64 strings as they were before the table drove them."""

    def test_openssl_configure_arguments(self) -> None:
        config = recipes_net.openssl_config(X86)
        self.assertEqual(config[0], "linux-x86_64")
        self.assertNotIn("no-asm", config)
        self.assertEqual(config, recipes_net.OPENSSL)

    def test_simdutf_drops_only_the_x86_kernels(self) -> None:
        self.assertEqual(toolenv.simdutf_flags(X86),
                         "-DSIMDUTF_IMPLEMENTATION_ICELAKE=0 -DSIMDUTF_IMPLEMENTATION_HASWELL=0 "
                         "-DSIMDUTF_IMPLEMENTATION_WESTMERE=0")
        self.assertEqual(port_cmake.simd_flags(), toolenv.simdutf_flags(X86))

    def test_the_port_keeps_its_jit(self) -> None:
        self.assertEqual(port_cmake.portable_options(), {})

    def test_jsc_keeps_both_shells(self) -> None:
        webkit = jsc_webkit()
        self.assertEqual(webkit.options(False)["ENABLE_C_LOOP"], "ON")
        self.assertEqual(webkit.options(True)["ENABLE_JIT"], "ON")


class PortableMode(unittest.TestCase):
    def test_openssl_builds_its_c_code_only(self) -> None:
        config = recipes_net.openssl_config(AARCH64)
        self.assertEqual(config[0], "linux-aarch64")
        self.assertEqual(config[-1], "no-asm")
        self.assertEqual(config[1:-1], recipes_net.openssl_config(X86)[1:])

    def test_a_row_without_openssl_has_no_configuration(self) -> None:
        self.assertEqual(recipes_net.openssl_config(WASM), [])

    def test_simdutf_builds_its_fallback_only(self) -> None:
        flags = toolenv.simdutf_flags(AARCH64).split()
        for kernel in ("ICELAKE", "HASWELL", "WESTMERE", "ARM64", "RVV"):
            self.assertIn(f"-DSIMDUTF_IMPLEMENTATION_{kernel}=0", flags)
        self.assertNotIn("-DSIMDUTF_IMPLEMENTATION_FALLBACK=0", flags)

    def test_the_port_runs_the_c_loop(self) -> None:
        with mock.patch.object(toolenv, "TARGET", AARCH64):
            options = port_cmake.portable_options()
        self.assertEqual(options["ENABLE_JIT"], "OFF")
        self.assertEqual(options["ENABLE_DFG_JIT"], "OFF")
        self.assertEqual(options["ENABLE_C_LOOP"], "ON")

    def test_jsc_has_no_jit_shell(self) -> None:
        webkit = jsc_webkit()
        with mock.patch.object(toolenv, "TARGET", AARCH64):
            self.assertEqual(webkit.options(False)["ENABLE_JIT"], "OFF")
            with self.assertRaises(toolenv.BuildError):
                webkit.options(True)


if __name__ == "__main__":
    unittest.main()
