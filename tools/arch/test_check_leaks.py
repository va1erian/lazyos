#!/usr/bin/env python3
"""Self-test of tools/arch/check_leaks.py: the scan finds what it should,
ignores what it should, and `--ratchet` fails on any leak."""

from __future__ import annotations

import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import check_leaks  # noqa: E402
import facade  # noqa: E402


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
            "kernel/src/arch/x86_64/mp/ipi.rs",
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
        # The registers by name are the ABI backends' (and the CPU backend's) only.
        by_name = "let r = regs.abi_registers();\nUserContext::from_abi_registers(&UserRegisters { rip });"
        self.assertEqual(rules(by_name, "abi"), [])
        self.assertEqual(rules(by_name), ["abiregs", "abiregs", "abiregs"])
        # The ABI backend reaches the CPU through the seams only.
        self.assertEqual(rules("crate::arch::x86_64::gdt::selectors();", "abi"), ["backend"])
        self.assertEqual(
            [r for _, r in check_leaks.scan_text("arch::gdt::selectors();", "abi", through_facade=True)],
            ["facade"],
        )

    def test_facade_scanner_edge_cases(self):
        def facade_rules(source):
            return [r for _, r in check_leaks.scan_text(source, "rust", through_facade=True)]

        self.assertEqual(facade_rules("super::super::arch::msr::read(0);"), ["facade"])
        self.assertEqual(facade_rules("use crate::arch::*;"), ["facade"])
        self.assertEqual(facade_rules("use crate::arch::{\n    #[cfg(x)] lapic,\n    irq,\n};"), ["facade"])
        self.assertEqual(
            facade_rules("use crate::arch::{ #[cfg(any(\n a,\n b\n ))]\n mp, };"), ["facade"]
        )
        # An opted-out line that opens a group still opens it.
        self.assertEqual(
            facade_rules("use crate::arch::{ // arch-ok: test\n    lapic,\n};\nfn f(a: u8, smp: u8) {}"),
            ["facade"],
        )
        self.assertEqual(check_leaks.kind("kernel/src/process/linux/abi/common/a.rs"), "rust")

    def test_only_user_ptr_calls_the_raw_user_accessors(self):
        self.assertEqual(rules("unsafe { aspace::load_user::<u64>(addr) }"), ["usercopy"])
        self.assertEqual(rules("use crate::arch::aspace::{copy_user_out, Prot};"), ["usercopy"])
        # Through an alias, a multi-line group or a glob: the bare name.
        self.assertEqual(rules("unsafe { backend::copy_user_out(a, b) }"), ["usercopy"])
        self.assertEqual(rules("    borrow_user_mut,\n"), ["usercopy"])
        self.assertEqual(rules("user_ptr::with_user_bytes(at, len, f)"), [])
        self.assertEqual(check_leaks.kind("kernel/src/process/linux/abi/x86_64.rs"), "abi")
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for path in (
                "kernel/src/user_ptr.rs",
                "kernel/src/arch/null/aspace.rs",
                "kernel/src/arch/wasm/aspace/copy.rs",
                "kernel/src/mem/a.rs",
            ):
                (root / path).parent.mkdir(parents=True, exist_ok=True)
                (root / path).write_text("unsafe { aspace::copy_user_out(at, piece) };\n")
            found = check_leaks.scan(root)
            self.assertNotIn("kernel/src/user_ptr.rs", found)
            self.assertNotIn("kernel/src/arch/null/aspace.rs", found)
            self.assertNotIn("kernel/src/arch/wasm/aspace/copy.rs", found)
            self.assertEqual([r for _, r in found["kernel/src/mem/a.rs"]], ["usercopy"])

    def test_the_scanned_trees(self):
        self.assertEqual(check_leaks.kind("kernel/src/arch/mod.rs"), "rust")
        self.assertEqual(check_leaks.kind("kernel/src/tests/mem_suite/cow.rs"), "rust")
        self.assertEqual(check_leaks.kind("user/src/bin/init.rs"), "rust")
        self.assertEqual(check_leaks.kind("libs/lazyos-sys/src/raw.rs"), "rust")
        self.assertEqual(check_leaks.kind("tools/run_demo.py"), "build")
        self.assertEqual(check_leaks.kind("build_support/image.rs"), "build")
        self.assertEqual(check_leaks.kind("build.rs"), "build")


def facade_hits(source: str) -> int:
    return sum(
        1 for _, rule in check_leaks.scan_text(source, "rust", through_facade=True)
        if rule == "facade"
    )


class Facade(unittest.TestCase):
    def test_a_backend_module_through_the_facade_is_a_hit(self):
        for source in [
            "crate::arch::msr::write(msr::IA32_FS_BASE, 0);",
            "use crate::arch::io::{inb, outb};",
            "arch::lapic::eoi();",
            "let t = crate::platform::pit::count();",
            "use crate::{arch::gdt, mem};",
        ]:
            self.assertEqual(facade_hits(source), 1, source)

    def test_a_use_group_counts_each_backend_item_across_lines(self):
        self.assertEqual(facade_hits("use crate::arch::{event_timer, lapic, time};"), 2)
        self.assertEqual(
            facade_hits("use crate::arch::{\n    cpu,\n    idt::{self, X},\n    mp,\n};"), 2
        )
        self.assertEqual(facade_hits("use crate::platform::{pic, rtc};"), 2)
        # Nested items are paths inside the module, not modules.
        self.assertEqual(facade_hits("use crate::arch::{trap::{lapic, mp}};"), 0)

    def test_seams_and_other_paths_are_not_hits(self):
        for source in [
            "use crate::arch::{cpu, irq, time};",
            "use crate::arch::{cpu, smp};",
            "crate::arch::trap::TrapFrame::saved(base);",
            "crate::platform::window_poll();",
            "use core::arch::x86_64::__cpuid;",
            "crate::arch::init();",
            "// crate::arch::msr::write(0, 0);",
        ]:
            self.assertEqual(facade_hits(source), 0, source)
        # The backend path is the `backend` rule's, not counted twice.
        self.assertEqual(rules("crate::arch::x86_64::msr::write(0, 0);"), ["backend"])

    def test_only_kernel_sources_through_the_scan_are_checked(self):
        self.assertEqual(rules("crate::arch::msr::write(0, 0);"), [])
        self.assertEqual(
            [r for _, r in check_leaks.scan_text("arch::lapic::eoi();", "abi")],
            [],
        )

    def test_the_module_lists_match_the_backends(self):
        arch = facade.backend_modules(check_leaks.ROOT / "kernel/src/arch/x86_64/mod.rs")
        pc = facade.backend_modules(check_leaks.ROOT / "kernel/src/platform/pc/mod.rs")
        self.assertEqual(arch, set(facade.ARCH_MODULES))
        self.assertEqual(pc, set(facade.PLATFORM_MODULES))
        self.assertLessEqual(facade.ARCH_SEAMS, facade.ARCH_MODULES)

    def test_the_null_backends_export_exactly_the_seams(self):
        # Stage A9: the `null` backend is what another target builds, so it
        # holds the seams and nothing else; a seam added to one list and not
        # the other fails here or in `tools/arch/check_targets.py`.
        # Stage WA1b: so does the WebAssembly pair, whose machine adds one
        # module of its own, `host`: the imports the page or Node provides,
        # which both halves of that backend call. Stage WA3a adds the page's
        # `screen` (the damage map the page blits from) and `input` (the
        # ring the page writes), which only that machine has.
        web = {"host", "screen", "input"}
        for cpu, board, extra in (("null", "null", set()), ("wasm", "web", web)):
            arch = facade.backend_modules(check_leaks.ROOT / f"kernel/src/arch/{cpu}/mod.rs")
            machine = facade.backend_modules(check_leaks.ROOT / f"kernel/src/platform/{board}/mod.rs")
            self.assertEqual(arch, set(facade.ARCH_SEAMS), cpu)
            self.assertEqual(machine, set(facade.PLATFORM_SEAMS) | extra, board)


class Verdict(unittest.TestCase):
    def test_every_file_with_a_hit_is_a_problem(self):
        found = {"b.rs": [(1, "crate")], "a.rs": [(1, "asm"), (2, "asm")]}
        problems = check_leaks.problems(found)
        self.assertEqual(len(problems), 2)
        self.assertIn("a.rs: 2 x86-64 leak(s)", problems[0])
        self.assertIn("b.rs: 1 x86-64 leak(s)", problems[1])
        self.assertEqual(check_leaks.problems({}), [])


class EndToEnd(unittest.TestCase):
    def run_in(self, files: dict[str, str]) -> int:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for path, text in files.items():
                (root / path).parent.mkdir(parents=True, exist_ok=True)
                (root / path).write_text(text, encoding="utf-8")
            return check_leaks.main(["--root", str(root), "--ratchet", "--summary"])

    def test_a_leak_outside_the_backend_fails_and_one_inside_passes(self):
        leak = 'use x86_64::VirtAddr;\n'
        self.assertEqual(self.run_in({"kernel/src/mem/a.rs": leak}), 1)
        self.assertEqual(self.run_in({"kernel/src/arch/x86_64/a.rs": leak}), 0)
        self.assertEqual(self.run_in({"libs/x/src/rng/x86_64.rs": leak}), 0)

    def test_a_facade_reach_through_fails_in_the_kernel_only(self):
        reach = "crate::arch::lapic::eoi();\n"
        self.assertEqual(self.run_in({"kernel/src/task/a.rs": reach}), 1)
        self.assertEqual(self.run_in({"user/src/a.rs": reach}), 0)

    def test_the_tree_has_no_leak(self):
        self.assertEqual(check_leaks.main(["--ratchet", "--summary"]), 0)


if __name__ == "__main__":
    unittest.main()
