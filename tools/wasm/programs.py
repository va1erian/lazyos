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
    python tools/wasm/programs.py --apps          # the page's core packages too (apps.py, packages.py)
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

import apps  # noqa: E402
import lazyos_target  # noqa: E402
import packages  # noqa: E402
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
#: The memory maximum a WASI fixture may declare: what an app gets
#: (`kernel/src/limits.rs`, `WASI_MEMORY_MAX`), linked by the fixtures'
#: `build.rs` (stage WA4b).
WASI_MEMORY_MAX = 256 << 20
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


def build(with_apps: bool = False) -> None:
    """The native programs and the WASI fixtures; the page's apps and their
    packages too when `with_apps` (`apps.py`, `packages.py`, stage WA4c)."""
    env = dict(os.environ)
    env.setdefault("CARGO_BUILD_JOBS", "6")
    # The compositor's UI probe lines (`UI:RECT name=window:<title>`) are
    # compiled in (`cfg(lazyos_ui_probe)`): the browser harness clicks the
    # login screen by them (stage WA3b). Always on, so the boot's build and
    # the page's are one; they print only where a compositor runs and the
    # volume's trace mask has `ui` (`wasm-volume --display` under
    # `LAZYOS_UI_PROBE=1`), which the services boot has neither of.
    env["LAZYOS_UI_PROBE"] = "1"
    command = [
        "cargo", "build", "-p", "user", "--bins", "--target", TARGET,
        "-Zbuild-std=core,alloc", "--target-dir", str(TARGET_DIR),
    ]
    print("building:", " ".join(command), flush=True)
    subprocess.run(command, cwd=ROOT, env=env, check=True)
    build_fixtures(env)
    if with_apps:
        apps.build_page(env)
        packages.pack_all()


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


def uleb(data: bytes, at: int) -> tuple[int, int]:
    """The unsigned LEB128 at `at`, and where the next field starts."""
    value = shift = 0
    while True:
        byte = data[at]
        at += 1
        value |= (byte & 0x7F) << shift
        shift += 7
        if byte < 0x80:
            return value, at


def imported_memory(data: bytes) -> tuple[int, int | None] | None:
    """The minimum and maximum pages of the memory a module imports, from
    its import section (Node lists imports without their limits)."""
    at = 8
    while at < len(data):
        section, at = data[at], at + 1
        size, at = uleb(data, at)
        end = at + size
        if section == 2:
            count, at = uleb(data, at)
            for _ in range(count):
                for _ in range(2):  # module and field names
                    length, at = uleb(data, at)
                    at += length
                kind, at = data[at], at + 1
                if kind == 2:
                    flags, at = data[at], at + 1
                    low, at = uleb(data, at)
                    high = uleb(data, at)[0] if flags & 1 else None
                    return low, high
                if kind in (0, 4):
                    at = uleb(data, at + (kind == 4))[1]
                elif kind == 1:
                    flags = data[at + 1]
                    at = uleb(data, at + 2)[1]
                    at = uleb(data, at)[1] if flags & 1 else at
                else:  # a global: its type and mutability
                    at += 2
        at = end
    return None


def memory_problems(name: str, path: Path) -> list[str]:
    """A WASI program declares a memory maximum no larger than an app's."""
    limits = imported_memory(path.read_bytes())
    if limits is None or limits[1] is None:
        return [f"{name}: imports no memory with a maximum"]
    if limits[1] * 65536 > WASI_MEMORY_MAX:
        return [f"{name}: declares {limits[1] * 65536} bytes of memory, past {WASI_MEMORY_MAX}"]
    return []


def problems_of(module: dict, wasi: bool | None = None) -> list[str]:
    """What is wrong with one module's imports and exports; a WASI program's
    by the WASI rules (by default the fixtures')."""
    name = Path(module["path"]).stem
    found = []
    if wasi is None:
        wasi = name in STD_PROGRAMS
    if wasi:
        imports = module["imports"]
        if WASI_MEMORY not in imports:
            found.append(f"{name}: a WASI program that does not import env.memory")
        for entry in imports:
            if not wasi_import_ok(entry):
                found.append(f"{name}: imports {entry}, not a WASI function")
        found.extend(memory_problems(name, Path(module["path"])))
    elif module["imports"] != IMPORTS:
        found.append(f"{name}: imports {module['imports']}, not only lazyos.syscall")
    exports = {entry["name"]: entry["kind"] for entry in module["exports"]}
    for export, kind in EXPORTS.items():
        if exports.get(export) != kind:
            found.append(f"{name}: no {kind} export `{export}`")
    return found


def listed(node: str, paths: list[Path]) -> list[dict]:
    """Each module's imports and exports, as Node lists them."""
    if not paths:
        return []
    out = subprocess.run(
        [node, "-e", LISTER, *map(str, paths)], capture_output=True, text=True, check=True,
    )
    return [json.loads(line) for line in out.stdout.splitlines()]


def wasi_problems(node: str, paths: list[Path]) -> list[str]:
    """What is wrong with `paths`, every one a WASI program."""
    return [problem for module in listed(node, paths) for problem in problems_of(module, True)]


def check(node: str, with_apps: bool = False) -> int:
    modules = sorted(OUT.glob("*.wasm"))
    names = {path.stem for path in modules}
    wanted = SERVICES + STD_PROGRAMS
    problems = [f"{program}: not built" for program in wanted if program not in names]
    for module in listed(node, modules):
        problems.extend(problems_of(module))
    if with_apps:
        page = apps.page_modules()
        problems += [f"{path.name}: not built" for path in page if not path.is_file()]
        problems += wasi_problems(node, [path for path in page if path.is_file()])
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
    parser.add_argument("--apps", action="store_true",
                        help="build, pack and check the page's apps too (apps.py, packages.py)")
    args = parser.parse_args()
    node = find_node(args.node)
    check_node(node)
    if not args.no_build:
        build(args.apps)
    return check(node, args.apps)


if __name__ == "__main__":
    raise SystemExit(main())
