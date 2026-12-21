#!/usr/bin/env python3
"""Build the xui apps and the LazyRAD player for WebAssembly (stage WA4b2).

An xui app is a `std` program: `xui-app` built for the target table's
wasm32 `linux` triple (`wasm32-wasip1-threads`, the WASI personality of
docs/arch-abstraction-plan.md 5.3), release, in a target directory of its
own (`target/wasm-xui`). It imports the WASI functions, its shared memory
and the native gate (`lazyos.syscall`), through which it reaches Messenger,
wait sets and the present call as it does on the PC. `xui-app`'s `build.rs`
links it with the memory maximum an app gets (256 MiB).

The page's volume carries the core apps as packages (stage WA4c): `--page`
builds their programs (`PAGE`, `PAGE_RAD`), and `packages.py` packs them
with `arch = "wasm32"`; `programs.py --apps` does both and checks the
modules with the WASI rules. `--page` also builds the login screen and
LazyShell (stage WA3b), which the volume carries as programs.

Run on its own, this builds every app bin of `xui-app`, Docs (`xui-docs`)
and `lrplay` (and the LazyRAD IDE) for the target, checks each module's imports the way
`programs.py` checks the fixtures, and prints their sizes. Left out, with
the reason: `xui-term` (a pty, `setsid` and job control: WASI has neither
fork nor a terminal) and Mail (`tokio` sockets and SQLite's C build).

Usage
-----
    python tools/wasm/apps.py                 # build every app + lrplay, check, sizes
    python tools/wasm/apps.py --page          # only the page's apps (packages.py packs them)
    python tools/wasm/apps.py --no-build      # check and size the modules built last
"""

from __future__ import annotations

import argparse
import os
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools"))

import lazyos_target  # noqa: E402

TARGET = lazyos_target.find("wasm32").linux
#: The page's apps (stage WA4c): `xui-app` bins and their cargo packages,
#: and the LazyRAD player (the Picture Viewer's program). `packages.py`
#: packs the core apps among them; the login screen and LazyShell (stage
#: WA3b) are not packages, and the page's volume takes them from
#: `RELEASE` (`wasm-volume --display`).
PAGE = (("xui-app", "xui-calc"), ("xui-app", "xui-settings"), ("xui-app", "xui-paint"),
        ("xui-docs", "xui-docs"), ("xui-app", "xui-greeter"), ("xui-app", "xui-shell"))
PAGE_RAD = ("lrplay",)
#: Where the apps are built.
TARGET_DIR = ROOT / "target" / "wasm-xui"
#: Where the release modules of `xui-app` land.
RELEASE = TARGET_DIR / TARGET / "release"
MANIFEST = ROOT / "xui-app" / "Cargo.toml"
#: The LazyRAD player and IDE, a workspace of their own.
LAZYRAD = ROOT / "lazyrad-os" / "Cargo.toml"
LAZYRAD_DIR = ROOT / "target" / "wasm-lazyrad"
LAZYRAD_BINS = ("lrplay", "lazyrad")
#: Docs, a workspace member of its own (its cargo package and bin).
DOCS = "xui-docs"
#: `xui-app` bins a WASI build cannot have, with why.
LEFT_OUT = {
    "xui-term": "a pty, setsid and job control: WASI has neither fork nor a terminal",
}


def page_modules() -> list[Path]:
    """The modules of the page's apps."""
    xui = [TARGET_DIR / TARGET / "release" / f"{binary}.wasm" for _, binary in PAGE]
    return xui + [LAZYRAD_DIR / TARGET / "release" / f"{name}.wasm" for name in PAGE_RAD]


def build_page(env: dict[str, str]) -> None:
    """The page's apps, for `packages.py`."""
    packages = sorted({package for package, _ in PAGE})
    select = [part for package in packages for part in ("-p", package)]
    select += [part for _, binary in PAGE for part in ("--bin", binary)]
    cargo(env, MANIFEST, TARGET_DIR, TARGET, select)
    cargo(env, LAZYRAD, LAZYRAD_DIR, TARGET, [part for name in PAGE_RAD for part in ("--bin", name)])


def cargo(env: dict[str, str], manifest: Path, target_dir: Path, target: str,
          select: list[str]) -> None:
    command = [
        "cargo", "build", "--release", "--target", target, "--manifest-path", str(manifest),
        "--target-dir", str(target_dir), *select,
    ]
    print("building:", " ".join(command), flush=True)
    subprocess.run(command, cwd=ROOT, env=env, check=True)


def xui_bins() -> list[str]:
    """Every `[[bin]]` of `xui-app`'s manifest but those left out."""
    with MANIFEST.open("rb") as manifest:
        found = [entry["name"] for entry in tomllib.load(manifest).get("bin", [])]
    return [name for name in found if name not in LEFT_OUT]


def modules() -> list[Path]:
    """The built modules of every app, Docs and LazyRAD."""
    xui = [TARGET_DIR / TARGET / "release" / f"{name}.wasm" for name in [*xui_bins(), DOCS]]
    rad = [LAZYRAD_DIR / TARGET / "release" / f"{name}.wasm" for name in LAZYRAD_BINS]
    return xui + rad


def build_all(env: dict[str, str]) -> None:
    select = [part for name in [*xui_bins(), DOCS] for part in ("--bin", name)]
    cargo(env, MANIFEST, TARGET_DIR, TARGET, ["-p", "xui-app", "-p", DOCS, *select])
    cargo(env, LAZYRAD, LAZYRAD_DIR, TARGET, [part for name in LAZYRAD_BINS for part in ("--bin", name)])


def main() -> int:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("--node", help="the node binary (default: PATH, then known places)")
    parser.add_argument("--no-build", action="store_true", help="check the modules built last")
    parser.add_argument("--page", action="store_true", help="only the page's apps")
    args = parser.parse_args()
    sys.path.insert(0, str(ROOT / "tools" / "wasm"))
    import programs  # noqa: E402  (imports this module: late, to avoid a cycle)
    from run import check_node, find_node  # noqa: E402

    node = find_node(args.node)
    check_node(node)
    if not args.no_build:
        env = dict(os.environ)
        env.setdefault("CARGO_BUILD_JOBS", "6")
        build_page(env) if args.page else build_all(env)
    for name, why in LEFT_OUT.items():
        print(f"left out: {name}: {why}")
    paths = page_modules() if args.page else modules()
    missing = [path for path in paths if not path.is_file()]
    problems = [f"{path.name}: not built" for path in missing]
    problems += programs.wasi_problems(node, [path for path in paths if path.is_file()])
    for path in paths:
        if path.is_file():
            print(f"  {path.stem}: {path.stat().st_size:,} bytes")
    for problem in problems:
        print(f"error: {problem}", file=sys.stderr)
    print(f"WASM apps: {len(paths) - len(missing)} modules for {TARGET}, {len(problems)} problems")
    return 1 if problems else 0


if __name__ == "__main__":
    raise SystemExit(main())
