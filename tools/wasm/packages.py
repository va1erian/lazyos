#!/usr/bin/env python3
"""Build the page's core packages for WebAssembly (stage WA4c).

The page's volume ships the core apps that need no fork, no pty and no
webd as packages, as a desktop image does (`docs/packages.md`, core
packages): the Calculator, Settings, Docs, Paint and the Picture Viewer,
a LazyRAD form on the player (`lrplay`). Each is the checked-in package
tree under `xui-app/packages/<short>/` with its program built for
`wasm32-wasip1-threads` (`apps.py`), packed by `tools/pkg/build.py` with:

- `arch = "wasm32"` (`pkgd` refuses a package of another CPU), and the
  workspace version, as `tools/xui/core_packages.py` stamps them;
- the program at `bin/<short>.wasm` and the manifest's `binary` naming
  it (the kernel tells a module by its bytes, not its name; the name
  says what it is);
- for the Picture Viewer, its LazyRAD project (`core_packages.CORE_APPS`),
  so it is the package a desktop image ships, the player swapped.

They go to `target/wasm-pkg/core/` with a `core.lst` in the format
`build_support/core_packages.rs` reads (both columns name the one archive:
nothing on the page autostarts), and `wasm-volume --display` embeds them in
`/system/packages` with the index `pkgd` provisions from.

Usage
-----
    python tools/wasm/packages.py      # pack what apps.py built (apps.py --page builds it)
"""

from __future__ import annotations

import hashlib
import re
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools" / "xui"))
sys.path.insert(0, str(ROOT / "tools" / "wasm"))

import apps  # noqa: E402
import core_packages  # noqa: E402  (puts tools/ and tools/pkg on the path)
from core_packages import pkgbuild  # noqa: E402
from outfile import copy_file, copy_if_changed, copy_tree, write_if_changed  # noqa: E402

ARCH = "wasm32"
OUT = ROOT / "target" / "wasm-pkg" / "core"
#: short id -> the program's module (`apps.PAGE`, `apps.PAGE_RAD`). The
#: order is the launcher's: `init` lists the core apps by system name.
PAGE_APPS = {
    "calc": "xui-calc",
    "docs": "xui-docs",
    "paint": "xui-paint",
    "pictures": "lrplay",
    "settings": "xui-settings",
}


class PackError(Exception):
    """A page package could not be built."""


def wasm_binary(text: str, short: str) -> str:
    """The manifest with its one `[entry] binary` naming `bin/<short>.wasm`."""
    text, count = re.subn(r'^binary\s*=\s*"bin/[^"]+"', f'binary = "bin/{short}.wasm"', text,
                          count=1, flags=re.M)
    if count != 1:
        raise PackError(f"{short}: the manifest has no `binary = \"bin/...\"` line")
    return text


def pack(short: str, module: Path, version: str, out_dir: Path) -> Path:
    """One package: the source tree, its project, the module, the manifest."""
    app = core_packages.CORE_APPS[short]
    with tempfile.TemporaryDirectory() as scratch:
        tree = Path(scratch) / short
        copy_tree(core_packages.SOURCES / short, tree)
        core_packages.copy_project(app, tree)
        manifest = tree / "manifest.toml"
        text = core_packages.render_manifest(manifest.read_text(encoding="utf-8"), version,
                                             False, ARCH)
        manifest.write_text(wasm_binary(text, short), encoding="utf-8", newline="\n")
        copy_file(module, tree / "bin" / f"{short}.wasm")
        try:
            archive = pkgbuild.build(tree, Path(scratch) / "dist")
        except pkgbuild.BuildError as error:
            raise PackError(f"{short}: {error}") from error
        size = archive.stat().st_size
        if size > core_packages.MAX_PACKAGE_FILE:
            raise PackError(f"{short}: {archive.name} is {size} bytes, over pkgd's "
                            f"{core_packages.MAX_PACKAGE_FILE}-byte package limit")
        out_dir.mkdir(parents=True, exist_ok=True)
        final = out_dir / archive.name
        copy_if_changed(archive, final)
    return final


def module_of(binary: str) -> Path:
    """The built module of the page app `binary`."""
    return next(path for path in apps.page_modules() if path.stem == binary)


def pack_all(out_dir: Path = OUT) -> list[Path]:
    """Every page package, the stale ones removed, and `core.lst`."""
    version = core_packages.workspace_version()
    lines = ["# short system_name version file digest autostart_file autostart_digest"]
    written = []
    for short, binary in PAGE_APPS.items():
        module = module_of(binary)
        if not module.is_file():
            raise PackError(f"{short}: {module} is not built (python tools/wasm/apps.py --page)")
        archive = pack(short, module, version, out_dir)
        digest = hashlib.sha256(archive.read_bytes()).hexdigest()
        system_name = archive.name[: -len(f"-{version}.lzp")]
        name = archive.name
        lines.append(" ".join([short, system_name, version, name, digest, name, digest]))
        written.append(archive)
    for stale in out_dir.glob("*.lzp"):
        if stale not in written:
            stale.unlink()
    write_if_changed(out_dir / core_packages.LIST, ("\n".join(lines) + "\n").encode("utf-8"))
    return written


def main() -> int:
    try:
        for archive in pack_all():
            print(f"  {archive.name}: {archive.stat().st_size:,} bytes")
    except (PackError, core_packages.CoreError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 1
    print(f"WASM packages: {len(PAGE_APPS)} for {ARCH} in {OUT}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
