"""What a jar's classes refer to: the classes and methods named in each class file's constant
pool (JVMS 4.4), and the closure of an app's references through LazyVM's `lazy-api.jar`.

`package.py` turns these references into a package's grants. A class file comes from the
app's author, so it is read as untrusted input: every malformed file is a `ClassError`,
never an exception from deep inside the parser.
"""

from __future__ import annotations

import struct
import zipfile
import zlib
from dataclasses import dataclass, field
from pathlib import Path

MAGIC = 0xCAFEBABE
# Bytes after the tag of each fixed-size constant (JVMS 4.4, Table 4.4-B).
FIXED = {3: 4, 4: 4, 5: 8, 6: 8, 7: 2, 8: 2, 9: 4, 10: 4, 11: 4, 12: 4,
         15: 3, 16: 2, 17: 4, 18: 4, 19: 2, 20: 2}
UTF8, CLASS, METHODREF, INTERFACE_METHODREF, NAME_AND_TYPE = 1, 7, 10, 11, 12
# A class file larger than this is refused before it is parsed.
MAX_CLASS = 16 * 1024 * 1024
# The prefix of the class library's own classes in `lazy-api.jar` (`lazy.os`), which the
# closure walks through; generated classes (`os/lazy/...`, `app/...`) are where it stops.
LIBRARY = "lazy/"


class ClassError(Exception):
    """A jar or class file that cannot be read."""


@dataclass
class Refs:
    """The classes and `(class, method)` pairs one class file names."""

    classes: set[str] = field(default_factory=set)
    methods: set[tuple[str, str]] = field(default_factory=set)


def read_class(data: bytes, where: str) -> Refs:
    """The references in one class file's constant pool."""
    try:
        return _read(data)
    except (struct.error, IndexError, UnicodeDecodeError, KeyError) as error:
        raise ClassError(f"{where}: malformed class file ({error})") from error


def _read(data: bytes) -> Refs:
    if len(data) > MAX_CLASS:
        raise ClassError("class file too large")
    magic, _minor, _major, count = struct.unpack_from(">IHHH", data, 0)
    if magic != MAGIC:
        raise ClassError("not a class file")
    pool: dict[int, tuple] = {}
    pos, index = 10, 1
    while index < count:
        tag = data[pos]
        if tag == UTF8:
            (length,) = struct.unpack_from(">H", data, pos + 1)
            end = pos + 3 + length
            if end > len(data):
                raise ClassError("truncated constant pool")
            # Modified UTF-8 (JVMS 4.4.7) differs from UTF-8 only for NUL and supplementary
            # characters, which no class or method name a grant depends on contains.
            pool[index] = (tag, data[pos + 3:end].decode("utf-8", "replace"))
            pos = end
        elif tag in FIXED:
            size = FIXED[tag]
            if pos + 1 + size > len(data):
                raise ClassError("truncated constant pool")
            pool[index] = (tag, data[pos + 1:pos + 1 + size])
            pos += 1 + size
        else:
            raise ClassError(f"constant {index} has unknown tag {tag}")
        index += 2 if tag in (5, 6) else 1  # a long or double takes two slots
    return _refs(pool)


def _refs(pool: dict[int, tuple]) -> Refs:
    def utf8(i: int) -> str:
        tag, value = pool[i]
        if tag != UTF8:
            raise ClassError(f"constant {i} is not a name")
        return value

    def u2(raw: bytes, at: int) -> int:
        return struct.unpack_from(">H", raw, at)[0]

    def class_name(i: int) -> str:
        tag, raw = pool[i]
        if tag != CLASS:
            raise ClassError(f"constant {i} is not a class")
        return element(utf8(u2(raw, 0)))

    refs = Refs()
    for tag, raw in pool.values():
        if tag == CLASS:
            refs.classes.add(element(utf8(u2(raw, 0))))
        elif tag in (METHODREF, INTERFACE_METHODREF):
            nat_tag, nat = pool[u2(raw, 2)]
            if nat_tag != NAME_AND_TYPE:
                raise ClassError("a method reference without a name and type")
            refs.methods.add((class_name(u2(raw, 0)), utf8(u2(nat, 0))))
    refs.classes.discard("")
    return refs


def element(name: str) -> str:
    """An array class's element class (`[[Lp/C;` -> `p/C`); a primitive array names none."""
    stripped = name.lstrip("[")
    if stripped == name:
        return name
    return stripped[1:-1] if stripped.startswith("L") and stripped.endswith(";") else ""


def jar_classes(path: Path) -> dict[str, bytes]:
    """`{internal class name: class file}` for every class in the jar at `path`."""
    try:
        with zipfile.ZipFile(path) as jar:
            out = {}
            for info in jar.infolist():
                if info.filename.endswith(".class") and not info.is_dir():
                    if info.file_size > MAX_CLASS:
                        raise ClassError(f"{path}: {info.filename} is too large")
                    out[info.filename[: -len(".class")]] = jar.read(info)
            return out
    except (zipfile.BadZipFile, OSError, RuntimeError, ValueError, EOFError, NotImplementedError,
            zlib.error) as error:
        raise ClassError(f"{path}: not a readable jar ({error})") from error


def app_methods(app: dict[str, bytes], api: dict[str, bytes],
                generated: set[str]) -> set[tuple[str, str]]:
    """The methods an app calls: those its own classes name, and, through the class library
    in `lazy-api.jar` (`lazy.os`) that they use, the methods that library names for it.
    Nothing inside a generated package (`generated`, as `os/lazy/notify/v1`) is followed or
    counted: a generated client naming its own topics is not the app subscribing to them."""
    methods: set[tuple[str, str]] = set()
    seen: set[str] = set()
    todo = [(name, data) for name, data in app.items() if package_of(name) not in generated]
    while todo:
        name, data = todo.pop()
        if name in seen:
            continue
        seen.add(name)
        refs = read_class(data, name)
        methods |= refs.methods
        for used in refs.classes:
            if used.startswith(LIBRARY) and used in api and used not in app and used not in seen:
                todo.append((used, api[used]))
    return methods


def package_of(name: str) -> str:
    """`os/lazy/notify/v1/Notify` -> `os/lazy/notify/v1`."""
    return name.rpartition("/")[0]
