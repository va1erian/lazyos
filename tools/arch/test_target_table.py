#!/usr/bin/env python3
"""The two target tables agree (stage A8 of docs/arch-abstraction-plan.md).

`build_support/target.rs` (the image build) and `tools/lazyos_target.py`
(the Python front ends and recipes) hold the same rows. This test reads the
Rust table as text, row by row and field by field, and compares it with the
Python one. It also holds the files that cannot read a table to the default
row: `Cargo.toml`'s artifact targets, `rust-toolchain.toml`'s targets and
`.cargo/config.toml`'s per-target section.
"""

from __future__ import annotations

import re
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools"))

import lazyos_target  # noqa: E402

RUST_TABLE = ROOT / "build_support" / "target.rs"
ROW = re.compile(r"^\s*Target \{\n(.*?)^\s*\},?\n", re.M | re.S)
FIELD = re.compile(r"^\s*(\w+): (.*),\s*$")


def rust_value(text: str):
    """One field's Rust literal as the Python table writes it."""
    if text in ("true", "false"):
        return text == "true"
    if text == "None":
        return None
    some = re.fullmatch(r'Some\("([^"]*)"\)', text)
    if some:
        return some.group(1)
    plain = re.fullmatch(r'"([^"]*)"', text)
    if plain:
        return plain.group(1)
    array = re.fullmatch(r"&\[(.*)\]", text)
    if array:
        return tuple(re.findall(r'"([^"]*)"', array.group(1)))
    raise ValueError(f"target.rs: cannot read {text!r}; keep one `field: literal,` per line")


def rust_rows() -> list[dict]:
    text = RUST_TABLE.read_text(encoding="utf-8")
    table = text.split("pub const TARGETS: &[Target] = &[", 1)[1].split("\n];", 1)[0] + "\n"
    rows = []
    for body in ROW.findall(table):
        row = {}
        for line in body.splitlines():
            match = FIELD.match(line)
            if not match:
                raise ValueError(f"target.rs: unexpected line {line!r}")
            row[match.group(1)] = rust_value(match.group(2))
        rows.append(row)
    return rows


class Tables(unittest.TestCase):
    def test_the_rows_are_the_same(self):
        python = [row.__dict__ for row in lazyos_target.TARGETS]
        self.assertEqual(rust_rows(), python)

    def test_the_default_is_the_same(self):
        text = RUST_TABLE.read_text(encoding="utf-8")
        self.assertIn(f'pub const DEFAULT: &str = "{lazyos_target.DEFAULT}";', text)

    def test_the_fields_are_declared_in_the_same_order(self):
        text = RUST_TABLE.read_text(encoding="utf-8")
        struct = text.split("pub struct Target {", 1)[1].split("\n}", 1)[0]
        rust_fields = re.findall(r"^\s*pub (\w+):", struct, re.M)
        self.assertEqual(rust_fields, list(lazyos_target.Target.__dataclass_fields__))


class FixedFiles(unittest.TestCase):
    """The files a table cannot reach name the default row's triples."""

    row = lazyos_target.find(lazyos_target.DEFAULT)

    def test_cargo_artifact_targets(self):
        text = (ROOT / "Cargo.toml").read_text(encoding="utf-8")
        targets = set(re.findall(r'artifact = "bin", target = "([^"]+)"', text))
        self.assertTrue(targets)
        self.assertEqual(targets, {self.row.kernel, self.row.native})

    def test_rust_toolchain_targets(self):
        text = (ROOT / "rust-toolchain.toml").read_text(encoding="utf-8")
        self.assertIn(f'"{self.row.kernel}"', text)

    def test_cargo_config_section(self):
        text = (ROOT / ".cargo" / "config.toml").read_text(encoding="utf-8")
        self.assertIn(f"[target.{self.row.kernel}]", text)


class Selection(unittest.TestCase):
    def test_the_default_when_unset_or_empty(self):
        self.assertEqual(lazyos_target.current({}).name, "x86_64")
        self.assertEqual(lazyos_target.current({"LAZYOS_ARCH": ""}).name, "x86_64")

    def test_rows_without_a_backend_and_unknown_names_are_refused(self):
        for name in ("aarch64", "wasm32", "pdp11"):
            with self.assertRaises(lazyos_target.TargetError) as caught:
                lazyos_target.current({"LAZYOS_ARCH": name})
            self.assertIn(f"LAZYOS_ARCH={name}", str(caught.exception))

    def test_the_default_rows_names(self):
        env = {"LAZYOS_ARCH": "x86_64"}
        self.assertEqual(lazyos_target.qemu_binary(env), "qemu-system-x86_64")
        self.assertEqual(lazyos_target.linux_triple(env), "x86_64-unknown-linux-musl")
        self.assertEqual(lazyos_target.zig_target(env), "x86_64-linux-musl")


if __name__ == "__main__":
    unittest.main()
