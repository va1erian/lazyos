#!/usr/bin/env python3
"""Build the native programs (`user/`) for WebAssembly (stage WA2).

The triple comes from the target table (`tools/lazyos_target.py`, the
`wasm32` row's `native`), as every front end's does (stage A8 of
docs/arch-abstraction-plan.md). Each program is a module on a memory of its
own that imports one function, `lazyos.syscall` (lazyos-sys's
`raw/wasm32.rs`, frozen as the `cpu wasm32` lines of `abi/syscalls.abi`),
and exports `_start` and its memory, which is what the kernel's program
loader checks (`libs/wasmprog`) and the host instantiates.

After the build, Node reads every module's imports and exports and the run
fails if one imports or lacks anything else. The services the WA2 boot
starts are checked by name, so a build that stopped making one fails too.

Usage
-----
    python tools/wasm/programs.py                 # build every program + check
    python tools/wasm/programs.py --no-build      # check the modules built last
    python tools/wasm/programs.py --node <path>   # a node binary not on PATH
"""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools"))
sys.path.insert(0, str(ROOT / "tools" / "wasm"))

import lazyos_target  # noqa: E402
from run import check_node, find_node  # noqa: E402

TARGET = lazyos_target.find("wasm32").native
TARGET_DIR = ROOT / "target" / "wasm-programs"
OUT = TARGET_DIR / TARGET / "debug"
#: The services the WA2 boot starts (docs/arch-abstraction-plan.md 5.5).
SERVICES = ("init", "messengerd", "logd", "confd", "keyd", "accountsd")
#: What a program module may import, and must export.
IMPORTS = [{"module": "lazyos", "name": "syscall", "kind": "function"}]
EXPORTS = {"_start": "function", "memory": "memory"}
#: Node lists a module's imports and exports as JSON, one module per line.
LISTER = """
const fs = require("fs");
for (const path of process.argv.slice(1)) {
  const module = new WebAssembly.Module(fs.readFileSync(path));
  console.log(JSON.stringify({
    path,
    imports: WebAssembly.Module.imports(module),
    exports: WebAssembly.Module.exports(module),
  }));
}
"""


def build() -> None:
    env = dict(os.environ)
    env.setdefault("CARGO_BUILD_JOBS", "6")
    command = [
        "cargo", "build", "-p", "user", "--bins", "--target", TARGET,
        "-Zbuild-std=core,alloc", "--target-dir", str(TARGET_DIR),
    ]
    print("building:", " ".join(command), flush=True)
    subprocess.run(command, cwd=ROOT, env=env, check=True)


def problems_of(module: dict) -> list[str]:
    """What is wrong with one module's imports and exports."""
    name = Path(module["path"]).stem
    found = []
    if module["imports"] != IMPORTS:
        found.append(f"{name}: imports {module['imports']}, not only lazyos.syscall")
    exports = {entry["name"]: entry["kind"] for entry in module["exports"]}
    for export, kind in EXPORTS.items():
        if exports.get(export) != kind:
            found.append(f"{name}: no {kind} export `{export}`")
    return found


def check(node: str) -> int:
    modules = sorted(OUT.glob("*.wasm"))
    names = {path.stem for path in modules}
    problems = [f"{service}: not built" for service in SERVICES if service not in names]
    if modules:
        listed = subprocess.run(
            [node, "-e", LISTER, *map(str, modules)],
            capture_output=True, text=True, check=True,
        )
        for line in listed.stdout.splitlines():
            problems.extend(problems_of(json.loads(line)))
    for problem in problems:
        print(f"error: {problem}", file=sys.stderr)
    print(f"WASM programs: {len(modules)} modules for {TARGET} in {OUT}, {len(problems)} problems")
    return 1 if problems or not modules else 0


def main() -> int:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("--node", help="the node binary (default: PATH, then known places)")
    parser.add_argument("--no-build", action="store_true", help="check the modules built last")
    args = parser.parse_args()
    node = find_node(args.node)
    check_node(node)
    if not args.no_build:
        build()
    return check(node)


if __name__ == "__main__":
    raise SystemExit(main())
