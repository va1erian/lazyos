#!/usr/bin/env python3
"""Tests for `package.py`: the class-file reader, the closure through `lazy-api.jar`, the
grants, and a built `.lzp`. Class files are written here by hand (constant pools only), so
the tests need no JDK; LazyVM's `tools/package_test.py` checks real Java and Siesta jars.

Run: python tools/lazyvm/test_package.py
"""

from __future__ import annotations

import struct
import sys
import tempfile
import tomllib
import unittest
import zipfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import classrefs  # noqa: E402
import package  # noqa: E402

HEALTH = "os/lazy/healthd/v1/Healthd"
NOTIFY = "os/lazy/notify/v1/Notify"
STORE = "os/lazy/demo/store/v1/Store"
# An app's own interface: served under its own name, one topic of its own, one shared.
STORE_IDL = """
service "app.os.lazy.demo.store" implements os.lazy.demo.store.v1;
interface os.lazy.demo.store.v1 {
    method Get(key: String = 1) -> (value: String = 1);
    struct Change { key: String = 1 }
    topic "app/os.lazy.demo/changed" : Change qos=latest;
    topic "session/{session}/shared" : Change qos=latest;
}
"""


def utf8(text: str) -> bytes:
    raw = text.encode()
    return bytes([1]) + struct.pack(">H", len(raw)) + raw


def class_file(name: str, calls: list[tuple[str, str]], classes: tuple[str, ...] = ()) -> bytes:
    """A class file whose constant pool names `classes` and the methods `calls`."""
    pool: list[bytes] = []

    def add(entry: bytes) -> int:
        pool.append(entry)
        return len(pool)

    def klass(n: str) -> int:
        return add(bytes([7]) + struct.pack(">H", add(utf8(n))))

    klass(name)
    for c in classes:
        klass(c)
    for owner, method in calls:
        cls = klass(owner)
        nat = add(bytes([12]) + struct.pack(">HH", add(utf8(method)), add(utf8("()V"))))
        add(bytes([10]) + struct.pack(">HH", cls, nat))
    head = struct.pack(">IHHH", classrefs.MAGIC, 0, 52, len(pool) + 1)
    return head + b"".join(pool) + bytes(8)


def jar(path: Path, classes: dict[str, bytes]) -> Path:
    with zipfile.ZipFile(path, "w") as z:
        for name, data in classes.items():
            z.writestr(f"{name}.class", data)
    return path


class ReaderTests(unittest.TestCase):
    def test_methods_and_classes(self):
        refs = classrefs.read_class(class_file("a/Main", [(HEALTH, "connect")], ("[[La/B;", "[I")), "x")
        self.assertIn((HEALTH, "connect"), refs.methods)
        self.assertIn("a/B", refs.classes)
        self.assertNotIn("", refs.classes)

    def test_malformed_files_are_errors(self):
        good = class_file("a/Main", [(HEALTH, "connect")])
        bad = [b"", b"\xca\xfe", bytes(10), good[:-20],
               good[:10] + bytes([99]) + good[11:],  # an unknown tag
               struct.pack(">IHHH", classrefs.MAGIC, 0, 52, 2) + bytes([7, 0, 9])]  # a dangling index
        for data in bad:
            with self.subTest(data=data[:12]), self.assertRaises(classrefs.ClassError):
                classrefs.read_class(data, "bad")

    def test_not_a_jar(self):
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "x.jar"
            path.write_bytes(b"not a zip")
            with self.assertRaises(classrefs.ClassError):
                classrefs.jar_classes(path)


class GrantTests(unittest.TestCase):
    def grants(self, app: dict[str, bytes], api: dict[str, bytes] | None = None,
               system_name: str = "os.lazy.demo"):
        with tempfile.TemporaryDirectory() as d:
            app_jar = jar(Path(d) / "app.jar", app)
            api_jar = jar(Path(d) / "lazy-api.jar", api or {})
            idl = Path(d) / "store.midl"
            idl.write_text(STORE_IDL, encoding="utf-8")
            return package.app_grants(app_jar, api_jar, [idl], system_name)

    def test_connect_is_an_interface(self):
        g = self.grants({"a/Main": class_file("a/Main", [(HEALTH, "connect")])})
        self.assertEqual(g.interfaces, {"os.lazy.healthd.v1"})
        self.assertEqual(g.topics, set())

    def test_a_topic_is_subscribed_unless_served(self):
        sub = self.grants({"a/Main": class_file("a/Main", [(f"{HEALTH}Topics", "systemHealthFilter")])})
        self.assertEqual(sub.topics, {"subscribe:system/health/+"})
        pub = self.grants({"a/Main": class_file("a/Main", [
            (STORE, "publish"), (f"{STORE}Topics", "sessionShared"),
            (f"{STORE}Topics", "appOsLazyDemoChanged")])})
        self.assertEqual(pub.topics, {"publish:session/+/shared"})
        self.assertEqual(pub.serves, {"os.lazy.demo.store.v1"})
        self.assertEqual(pub.interfaces, set())

    def test_only_an_own_interface_is_served(self):
        with self.assertRaises(package.grants_of.GrantError):
            self.grants({"a/Main": class_file("a/Main", [(HEALTH, "publish")])})
        with self.assertRaises(package.grants_of.GrantError):
            self.grants({"a/Main": class_file("a/Main", [(STORE, "publish")])}, None, "os.lazy.other")
        own = package.grants_of.own_interface
        self.assertTrue(own("os.lazy.demo.store.v1", "os.lazy.demo"))
        for name in ("os.lazy.demo.v1", "os.lazy.demo.a.b.v1", "os.lazy.demox.store.v1",
                     "os.lazy.demo.store.x1", "os.lazy.demo..v1"):
            self.assertFalse(own(name, "os.lazy.demo"), name)

    def test_through_lazy_os(self):
        api = {"lazy/os/Notification": class_file("lazy/os/Notification", [(NOTIFY, "connect")]),
               "lazy/os/Unused": class_file("lazy/os/Unused", [(HEALTH, "connect")])}
        app = {"a/Main": class_file("a/Main", [("lazy/os/Notification", "error")],
                                    ("lazy/os/Notification",))}
        self.assertEqual(self.grants(app, api).interfaces, {"os.lazy.notify.v1"})

    def test_generated_classes_are_not_the_app(self):
        own = class_file(HEALTH, [(f"{HEALTH}Topics", "systemHealth")])
        self.assertEqual(self.grants({HEALTH: own}).topics, set())

    def test_a_window_needs_the_display(self):
        g = self.grants({"a/Main": class_file("a/Main", [("lazy/ui/Ui", "run")])})
        self.assertIn("os.lazy.display.v1", g.interfaces)
        self.assertIn("os.lazy.input.v1", g.interfaces)


class BuildTests(unittest.TestCase):
    def test_a_package_with_its_grants(self):
        with tempfile.TemporaryDirectory() as d:
            app = jar(Path(d) / "watch.jar", {"a/Main": class_file(
                "a/Main", [(HEALTH, "connect"), (f"{HEALTH}Topics", "systemHealthFilter")])})
            out = Path(d) / "out" / "watch.lzp"
            code = package.main(["--jar", str(app), "--out", str(out), "--system-name",
                                 "os.lazy.watch", "--name", 'Watch "it"',
                                 "--api", str(Path(d) / "none.jar")])
            self.assertEqual(code, 0)
            with zipfile.ZipFile(out) as z:
                manifest = tomllib.loads(z.read("manifest.toml").decode())
                self.assertIn("resources/watch.jar", z.namelist())
            self.assertEqual(manifest["app"]["name"], 'Watch "it"')
            self.assertEqual(manifest["entry"], {"binary": "resources/watch.jar", "abi": "lazyvm"})
            self.assertEqual(manifest["permissions"]["interfaces"], ["os.lazy.healthd.v1"])
            self.assertEqual(manifest["permissions"]["topics"], ["subscribe:system/health/+"])

    def test_every_manifest_string_is_quoted(self):
        args = package.parse(["--jar", 'my"app.jar', "--out", "o.lzp", "--system-name",
                              'os.lazy.x"\nevil = 1', "--version", "1\\0",
                              "--category", 'a"b', "--description", "two\nlines"])
        found = package.grants_of.Grants(interfaces={'x"y'})
        manifest = tomllib.loads(package.manifest(args, found))
        self.assertEqual(manifest["app"]["system_name"], 'os.lazy.x"\nevil = 1')
        self.assertEqual(manifest["app"]["version"], "1\\0")
        self.assertEqual(manifest["app"]["category"], 'a"b')
        self.assertEqual(manifest["app"]["description"], "two\nlines")
        self.assertNotIn("evil", manifest["app"])
        self.assertEqual(manifest["entry"]["binary"], 'resources/my"app.jar')
        self.assertEqual(manifest["permissions"]["interfaces"], ['x"y'])

    def test_a_bad_jar_fails_cleanly(self):
        with tempfile.TemporaryDirectory() as d:
            bad = Path(d) / "bad.jar"
            bad.write_bytes(b"nope")
            code = package.main(["--jar", str(bad), "--grants", "--system-name", "os.lazy.x"])
            self.assertEqual(code, 1)


if __name__ == "__main__":
    unittest.main()
