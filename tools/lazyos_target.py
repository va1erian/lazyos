"""The target table for the Python front ends and recipes (stage A8 of
docs/arch-abstraction-plan.md): one row per CPU, the same rows as
`build_support/target.rs`, which `tools/arch/test_target_table.py` keeps in
step with this file.

Every tool that names a triple, the emulator or a CPU flag reads it here:

    import lazyos_target
    TARGET = lazyos_target.current().linux

`LAZYOS_ARCH` picks the row (default `x86_64`). `current()` refuses, with a
message, a name the table does not hold and a row whose kernel backend does
not exist yet, so a front end stops before it builds anything.
"""

from __future__ import annotations

import os
from dataclasses import dataclass


@dataclass(frozen=True)
class Target:
    """One CPU the build knows (field by field `build_support/target.rs`)."""

    #: The `LAZYOS_ARCH` value.
    name: str
    #: The kernel's Rust triple.
    kernel: str
    #: The native programs' Rust triple (`user/`).
    native: str
    #: The Rust triple of `std` programs run through the Linux personality
    #: (WASI on WebAssembly).
    linux: str | None
    #: zig's spelling of the same target, for C and C++.
    zig: str | None
    #: The QEMU system emulator.
    qemu: str | None
    #: Baseline code generation for C built for the guest.
    c_flags: tuple[str, ...]
    #: OpenSSL's `Configure` target.
    openssl: str | None
    #: Third-party recipes build their portable code (no assembly, no JIT).
    portable: bool
    #: Whether an image builds for this CPU: a kernel backend and everything
    #: an image boots.
    backend: bool
    #: For a row with a kernel backend but no image yet, what it lacks: the
    #: refusal names it in place of "no backend".
    pending: str | None


DEFAULT = "x86_64"

TARGETS = (
    Target(
        name="x86_64",
        kernel="x86_64-unknown-none",
        native="x86_64-unknown-none",
        linux="x86_64-unknown-linux-musl",
        zig="x86_64-linux-musl",
        qemu="qemu-system-x86_64",
        c_flags=("-march=x86-64", "-mtune=generic"),
        openssl="linux-x86_64",
        portable=False,
        backend=True,
        pending=None,
    ),
    Target(
        name="aarch64",
        kernel="aarch64-unknown-none",
        native="aarch64-unknown-none",
        linux="aarch64-unknown-linux-musl",
        zig="aarch64-linux-musl",
        qemu="qemu-system-aarch64",
        c_flags=("-march=armv8-a",),
        openssl="linux-aarch64",
        portable=True,
        backend=False,
        pending=None,
    ),
    Target(
        name="wasm32",
        kernel="wasm32-unknown-unknown",
        native="wasm32-unknown-unknown",
        # The `std` personality on WebAssembly is WASI (stage WA4a).
        linux="wasm32-wasip1-threads",
        zig="wasm32-wasi",
        qemu=None,
        c_flags=(),
        openssl=None,
        portable=True,
        backend=False,
        pending=(
            "the kernel backend runs its suite (python tools/wasm/run.py), boots its services "
            "(tools/wasm/boot.py) and its desktop in a browser page (tools/wasm/browser.py), "
            "not from a disk image; packaged apps for it are stage WA4c"
        ),
    ),
)


class TargetError(SystemExit):
    """A row that cannot be built; a `SystemExit`, so a front end stops with
    the message and a failing status unless it catches it."""


def names() -> list[str]:
    return [row.name for row in TARGETS]


def find(name: str) -> Target | None:
    return next((row for row in TARGETS if row.name == name), None)


def buildable(name: str) -> Target:
    """The row `name` names, or a `TargetError` saying why it cannot be built
    (the same words as `build_support/target.rs`)."""
    row = find(name)
    if row is None:
        raise TargetError(
            f"LAZYOS_ARCH={name}: no such CPU in the target table ({', '.join(names())})"
        )
    if not row.backend and row.pending:
        raise TargetError(
            f"LAZYOS_ARCH={name}: no {name} image builds yet: {row.pending} "
            "(docs/arch-abstraction-plan.md)"
        )
    if not row.backend:
        raise TargetError(
            f"LAZYOS_ARCH={name}: the kernel has no {name} backend yet (only rows with a "
            "backend build; docs/arch-abstraction-plan.md)"
        )
    return row


def selected_name(env: dict[str, str] | None = None) -> str:
    """The name `LAZYOS_ARCH` gives in `env` (default `os.environ`), or the default."""
    value = (os.environ if env is None else env).get("LAZYOS_ARCH", "")
    return value or DEFAULT


def current(env: dict[str, str] | None = None) -> Target:
    """The row `LAZYOS_ARCH` selects; `TargetError` when it cannot be built."""
    return buildable(selected_name(env))


def qemu_binary(env: dict[str, str] | None = None) -> str:
    """The emulator of the selected row."""
    row = current(env)
    if row.qemu is None:
        raise TargetError(f"LAZYOS_ARCH={row.name}: the target table names no QEMU emulator")
    return row.qemu


def linux_triple(env: dict[str, str] | None = None) -> str:
    """The Rust triple of the selected row's Linux-personality programs."""
    row = current(env)
    if row.linux is None:
        raise TargetError(f"LAZYOS_ARCH={row.name}: the target table names no Linux triple")
    return row.linux


def zig_target(env: dict[str, str] | None = None) -> str:
    """zig's spelling of the selected row's target."""
    row = current(env)
    if row.zig is None:
        raise TargetError(f"LAZYOS_ARCH={row.name}: the target table names no zig target")
    return row.zig
