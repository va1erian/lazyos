"""The CPU an image is built for, as the Advanced tab's raw switch
(`LAZYOS_ARCH`, `run_demo.py --arch`): a row of the target table
(`build_support/target.rs`, mirrored by `tools/lazyos_target.py`).

Empty means the environment's `LAZYOS_ARCH`, else the table's default
(x86-64). A row whose kernel has no backend yet is refused here, before a
build starts, with the words the image build would stop with.
"""

from __future__ import annotations

import lazyos_target  # tools/lazyos_target.py (tools/ is this package's parent)

#: The choices of the Advanced tab's "CPU" box: empty (the default) and every row.
CHOICES = ["", *lazyos_target.names()]


def arch_name(cfg: dict) -> str:
    """The row the Advanced tab's "CPU" box names, or "" for the default.
    Raises ``ValueError`` on a row that cannot be built."""
    value = str(cfg.get("arch") or "").strip()
    if not value:
        return ""
    try:
        return lazyos_target.buildable(value).name
    except lazyos_target.TargetError as error:
        raise ValueError(str(error)) from error


def arch_env(cfg: dict) -> dict[str, str]:
    """`LAZYOS_ARCH` for the image build, when the box names a row."""
    name = arch_name(cfg)
    return {"LAZYOS_ARCH": name} if name else {}


def arch_argv(cfg: dict) -> list[str]:
    """`--arch CPU` for `run_demo.py`, which sets `LAZYOS_ARCH` itself."""
    name = arch_name(cfg)
    return ["--arch", name] if name else []
