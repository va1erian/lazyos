#!/usr/bin/env python3
"""Self-test of tools/arch/check_leaks.py: the scan finds what it should,
ignores what it should, and `--ratchet` fails when it should."""

from __future__ import annotations

import json
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import check_leaks  # noqa: E402


def rules(source: str, file_kind: str = "rust", python: bool = False) -> list[str]:
    return [rule for _, rule in check_leaks.scan_text(source, file_kind, python)]


class Scan(unittest.TestCase):
    def test_every_rust_leak_form_is_found(self):
        cases = {
            "use x86_64::VirtAddr;": ["crate"],
            "let cr3 = x86_64::registers::control::Cr3::read();": ["crate"],
            "use core::arch::x86_64::_rdtsc;": ["corearch"],
            "use core::arch::asm;": ["corearch"],
            'asm!("cli", options(nomem, nostack));': ["asm"],
            'core::arch::global_asm!(".text");': ["corearch"],
            "crate::arch::x86_64::lapic::eoi();": ["backend"],
            "crate::platform::pc::pic::init();": ["backend"],
            "let nr = frame.rax;": ["register"],
            "regs.rip = entry; regs.rsp = stack;": ["register", "register"],
            "let frame = addr >> 12;": ["page"],
            "let first = ptr & !0xfff;": ["page"],
            "let mut va = start & !0xFFF;": ["page"],
            "ok = va & 0xFFF == 0;": ["page"],
            'let target = "x86_64-unknown-none";': ["triple"],
            "let base = addr & !0xFFF;": ["page"],
            "let pages = len.div_ceil(4096); // of the page table": ["page"],
            "map(virt, 0x1000);": ["page"],
        }
        for source, expected in cases.items():
            self.assertEqual(rules(source), expected, source)

    def test_ordinary_code_is_not_a_hit(self):
        for source in [
            "// asm!(\"cli\") is what the x86_64 backend does",
            "/// reads frame.rax",
            "crate::arch::irq_window::poll_point();",
            "crate::platform::pic::eoi(0);",
            "let buf = [0u8; 4096];",
            "let rip = frame.ip();",
            "let n = self.rax();",
            "let shift = value << 120;",
            "let block = vec![0u8; 4096]; // arch-ok: a page-sized frame buffer",
            "pub const W2_AGG_EN: (usize, u32) = (2, 1 << 12);",
            "let verb = ((command >> 8) & 0xFFF) as u16;",
            "self.0 ^= self.0 >> 12;",
            "pub const PAGE_PRESENT_FLAG: u32 = 1 << 12;",
            "#[cfg(target_arch = \"x86_64\")]",
        ]:
            self.assertEqual(rules(source), [], source)

    def test_a_build_file_is_scanned_for_triples_only(self):
        self.assertEqual(
            rules('TARGET = "x86_64-unknown-none"\nQEMU = "qemu-system-x86_64"', "build", True),
            ["triple", "triple"],
        )
        self.assertEqual(rules("# builds for x86_64-unknown-none", "build", True), [])
        self.assertEqual(rules('host = "x86_64-pc-windows-msvc"', "build", True), [])
        self.assertEqual(rules("frame.rax = 4096 >> 12", "build", True), [])


class Scope(unittest.TestCase):
    def test_backends_vendor_and_the_lint_are_out_of_scope(self):
        for path in [
            "kernel/src/arch/x86_64/gdt.rs",
            "kernel/src/arch/x86_64/smp/ipi.rs",
            "kernel/src/platform/pc/pic.rs",
            "kernel/src/tests/x86_64/gdt.rs",
            "libs/lazyos-sys/src/raw/x86_64.rs",
            "libs/vendor/foo/src/lib.rs",
            "tools/arch/check_leaks.py",
            "tools/lazyos_target.py",
            "build_support/target.rs",
            "docs/arch.md",
            "xui-app/src/main.rs",
        ]:
            self.assertIsNone(check_leaks.kind(path), path)

    def test_an_abi_backend_is_scanned_for_instructions_only(self):
        path = "kernel/src/process/linux/abi/x86_64/sigframe.rs"
        self.assertEqual(check_leaks.kind(path), "abi")
        self.assertEqual(check_leaks.kind("kernel/src/process/linux/abi/mod.rs"), "rust")
        self.assertEqual(
            rules("use core::arch::x86_64 as x86;\nasm!(\"cpuid\");\nuse x86_64::registers;", "abi"),
            ["corearch", "asm", "crate"],
        )
        self.assertEqual(
            rules("write_u64(mc + lf::RIP, regs.rip);\nlet top = sp & !0xfff;", "abi"),
            [],
        )

    def test_the_scanned_trees(self):
        self.assertEqual(check_leaks.kind("kernel/src/arch/mod.rs"), "rust")
        self.assertEqual(check_leaks.kind("kernel/src/tests/mem_suite/cow.rs"), "rust")
        self.assertEqual(check_leaks.kind("user/src/bin/init.rs"), "rust")
        self.assertEqual(check_leaks.kind("libs/lazyos-sys/src/raw.rs"), "rust")
        self.assertEqual(check_leaks.kind("tools/run_demo.py"), "build")
        self.assertEqual(check_leaks.kind("build_support/image.rs"), "build")
        self.assertEqual(check_leaks.kind("build.rs"), "build")


class Ratchet(unittest.TestCase):
    def test_a_rise_and_a_new_file_fail(self):
        found = {"a.rs": [(1, "asm"), (2, "asm")], "new.rs": [(1, "crate")]}
        problems = check_leaks.ratchet(found, {"a.rs": 1})
        self.assertEqual(len(problems), 2)
        self.assertIn("a.rs: 2 x86-64 leak(s), baseline 1", problems[0])
        self.assertIn("new.rs: 1 x86-64 leak(s), baseline 0", problems[1])

    def test_an_unclaimed_improvement_fails_and_equal_counts_pass(self):
        self.assertIn("lower it", check_leaks.ratchet({}, {"a.rs": 1})[0])
        self.assertEqual(check_leaks.ratchet({"a.rs": [(1, "asm")]}, {"a.rs": 1}), [])


class EndToEnd(unittest.TestCase):
    def run_in(self, files: dict[str, str], baseline: dict[str, int]) -> int:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for path, text in files.items():
                (root / path).parent.mkdir(parents=True, exist_ok=True)
                (root / path).write_text(text, encoding="utf-8")
            saved = root / "baseline.json"
            saved.write_text(json.dumps(baseline), encoding="utf-8")
            argv = ["--root", str(root), "--baseline", str(saved), "--ratchet", "--summary"]
            return check_leaks.main(argv)

    def test_a_leak_outside_the_backend_fails_and_one_inside_passes(self):
        leak = 'use x86_64::VirtAddr;\n'
        self.assertEqual(self.run_in({"kernel/src/mem/a.rs": leak}, {}), 1)
        self.assertEqual(self.run_in({"kernel/src/mem/a.rs": leak}, {"kernel/src/mem/a.rs": 1}), 0)
        self.assertEqual(self.run_in({"kernel/src/arch/x86_64/a.rs": leak}, {}), 0)

    def test_the_committed_baseline_matches_the_tree(self):
        self.assertEqual(check_leaks.main(["--ratchet", "--summary"]), 0)


if __name__ == "__main__":
    unittest.main()
