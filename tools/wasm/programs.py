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

The `std` programs of the boot (stage WA4a) are WASI fixtures
(`tools/wasm/fixtures`, a workspace of its own), built for the row's
`linux` triple (`wasm32-wasip1-threads`) and copied beside the native
modules. A WASI module imports its memory (`env.memory`) and only WASI
functions (`wasi_snapshot_preview1.*`, `wasi.thread-spawn`), besides the
native gate; the kernel's loader checks each function's name and type
(`libs/wasmprog`, `libs/wasiabi`).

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
import shutil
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
#: The WASI fixtures: their triple, workspace and build.
STD_TARGET = lazyos_target.find("wasm32").linux
FIXTURES = ROOT / "tools" / "wasm" / "fixtures"
FIXTURES_DIR = ROOT / "target" / "wasm-fixtures"
FIXTURES_OUT = FIXTURES_DIR / STD_TARGET / "release"
#: The fixtures the boot runs (`build_support/wasm_volume.rs`).
STD_PROGRAMS = ("stdcheck", "threadcheck")
#: The modules a WASI module may import functions from.
WASI_MODULES = ("wasi_snapshot_preview1",)
WASI_THREADS = {"module": "wasi", "name": "thread-spawn", "kind": "function"}
WASI_MEMORY = {"module": "env", "name": "memory", "kind": "memory"}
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
    build_fixtures(env)


def build_fixtures(env: dict[str, str]) -> None:
    """The WASI fixtures, copied beside the native modules."""
    command = [
        "cargo", "build", "--release", "--target", STD_TARGET,
        "--manifest-path", str(FIXTURES / "Cargo.toml"), "--target-dir", str(FIXTURES_DIR),
    ]
    print("building:", " ".join(command), flush=True)
    subprocess.run(command, cwd=ROOT, env=env, check=True)
    for name in STD_PROGRAMS:
        shutil.copyfile(FIXTURES_OUT / f"{name}.wasm", OUT / f"{name}.wasm")


def wasi_import_ok(entry: dict) -> bool:
    """Whether one import is one a WASI program may have."""
    if entry == WASI_MEMORY or entry == WASI_THREADS or entry in IMPORTS:
        return True
    return entry["kind"] == "function" and entry["module"] in WASI_MODULES


def problems_of(module: dict) -> list[str]:
    """What is wrong with one module's imports and exports."""
    name = Path(module["path"]).stem
    found = []
    if name in STD_PROGRAMS:
        imports = module["imports"]
        if WASI_MEMORY not in imports:
            found.append(f"{name}: a WASI program that does not import env.memory")
        for entry in imports:
            if not wasi_import_ok(entry):
                found.append(f"{name}: imports {entry}, not a WASI function")
    elif module["imports"] != IMPORTS:
        found.append(f"{name}: imports {module['imports']}, not only lazyos.syscall")
    exports = {entry["name"]: entry["kind"] for entry in module["exports"]}
    for export, kind in EXPORTS.items():
        if exports.get(export) != kind:
            found.append(f"{name}: no {kind} export `{export}`")
    return found


def check(node: str) -> int:
    modules = sorted(OUT.glob("*.wasm"))
    names = {path.stem for path in modules}
    wanted = SERVICES + STD_PROGRAMS
    problems = [f"{program}: not built" for program in wanted if program not in names]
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
