"""A LazyVM app's grants from the methods it calls (docs/agents/lazyvm.md, "Packaging").

`midlc --java` gives every interface a client class whose `connect` reaches its service, the
same class's `publish` serving it, and a `<Base>Topics` class with one factory per declared
topic. So the calls an app makes say what its manifest needs:

* `connect` on an interface's class: the interface, in `permissions.interfaces`;
* `publish` on it: nothing, since an app serves under its own `app.<system_name>.<name>`
  names, which need no rule; but the kernel lets it advertise only interfaces of its own
  domain, `<system_name>.<name>.vN` (`kernel/src/ipc/policy.rs`), so serving any other is a
  `GrantError` here rather than a refusal at run time. The interface's topics are then the
  app's to publish;
* a topic factory: `subscribe:<pattern>`, or `publish:<pattern>` when the app serves the
  interface that declares the topic; a topic in the app's own `app/<system_name>/` needs none;
* any `lazy.ui` class: the display, cursor, input and clipboard interfaces every window uses.

The class names come from midlc's own Java naming, so the two cannot disagree.
"""

from __future__ import annotations

import re
import sys
from dataclasses import dataclass, field
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools" / "midlc"))
import midlc  # noqa: E402
from midlc_model import MidlError  # noqa: E402,F401  (package.py reports it)
from midlc_java_decls import topic_name  # noqa: E402
from midlc_java_names import base_name, package  # noqa: E402

# What a `lazy.ui` window needs from LazyOS (as the `notesj` and `writerj` packages).
UI = ("os.lazy.display.v1", "os.lazy.display.cursor.v1", "os.lazy.input.v1",
      "os.lazy.clipboard.v1")
UI_PACKAGE = "lazy/ui/"


@dataclass(frozen=True)
class Use:
    """One generated method an app may call: `connect`, `publish` or a topic factory."""

    kind: str  # "connect", "publish" or "topic"
    interface: str
    topic: str = ""


class GrantError(Exception):
    """An app that could not run as packaged."""


@dataclass
class Grants:
    interfaces: set[str] = field(default_factory=set)
    topics: set[str] = field(default_factory=set)
    serves: set[str] = field(default_factory=set)


def idl_files(lazyos: Path, extra: list[Path]) -> list[Path]:
    """LazyOS's interfaces, plus an app's own `.midl` files."""
    return sorted((lazyos / "idl").glob("*.midl")) + list(extra)


def uses(idl: list[Path]) -> tuple[dict[tuple[str, str], Use], set[str]]:
    """`{(class, method): Use}` for every interface in `idl`, and the generated packages."""
    table: dict[tuple[str, str], Use] = {}
    packages: set[str] = set()
    for interface in midlc.parse_all(idl):
        pkg = package(interface.name).replace(".", "/")
        packages.add(pkg)
        client = f"{pkg}/{base_name(interface.name)}"
        table[(client, "connect")] = Use("connect", interface.name)
        table[(client, "publish")] = Use("publish", interface.name)
        topics = f"{client}Topics"
        for topic in interface.topics:
            name = topic_name(topic)
            for method in (name, f"{name}Filter"):
                table[(topics, method)] = Use("topic", interface.name, topic.name)
    return table, packages


def grants(methods: set[tuple[str, str]], table: dict[tuple[str, str], Use],
           system_name: str) -> Grants:
    """The grants the calls in `methods` need, for the app `system_name`."""
    found = [table[m] for m in methods if m in table]
    out = Grants()
    out.serves = {u.interface for u in found if u.kind == "publish"}
    foreign = sorted(i for i in out.serves if not own_interface(i, system_name))
    if foreign:
        raise GrantError(f"{system_name} serves {', '.join(foreign)}; an app may serve only "
                         f"its own interfaces, {system_name}.<name>.v<N>")
    out.interfaces = {u.interface for u in found if u.kind == "connect"}
    own = f"app/{system_name}/"
    for use in found:
        if use.kind == "topic" and not use.topic.startswith(own):
            direction = "publish" if use.interface in out.serves else "subscribe"
            out.topics.add(f"{direction}:{use.topic}")
    if any(cls.startswith(UI_PACKAGE) for cls, _ in methods):
        out.interfaces |= set(UI)
    return out


def own_interface(interface: str, system_name: str) -> bool:
    """Whether `interface` is `<system_name>.<name>.vN`, one the app may advertise."""
    rest = interface.removeprefix(f"{system_name}.")
    parts = rest.split(".")
    return (rest != interface and len(parts) == 2 and parts[0] != ""
            and re.fullmatch(r"v[0-9]+", parts[1]) is not None)
