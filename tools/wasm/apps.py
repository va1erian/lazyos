"""Build the page's xui app for WebAssembly (stage WA4b2).

An xui app is a `std` program: `xui-app` built for the target table's
wasm32 `linux` triple (`wasm32-wasip1-threads`, the WASI personality of
docs/arch-abstraction-plan.md 5.3), release, in a target directory of its
own (`target/wasm-xui`). It imports the WASI functions, its shared memory
and the native gate (`lazyos.syscall`), through which it reaches Messenger,
wait sets and the present call as it does on the PC. `xui-app`'s `build.rs`
links it with the memory maximum an app gets (256 MiB).

The page's volume carries one app, at `fhs::bin::XAPP` (`xapp.wasm` beside
the native modules), which `init` starts as `user` (`user/src/bin/init/
wasi.rs`). `programs.py` checks it with the WASI rules.
"""

from __future__ import annotations

import shutil
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]

#: The xui app on the page's volume: its module name there, and the cargo
#: package and bin it is built from. The Calculator: small, no files, no
#: threads, the window and its keypad only.
APP = ("xapp", "xui-app", "xui-calc")
#: Where the apps are built.
TARGET_DIR = ROOT / "target" / "wasm-xui"
MANIFEST = ROOT / "xui-app" / "Cargo.toml"


def names() -> tuple[str, ...]:
    """The module names the apps take on the volume."""
    return (APP[0],)


def build(env: dict[str, str], target: str, out: Path) -> None:
    """The app, copied into `out` under its volume name."""
    name, package, binary = APP
    command = [
        "cargo", "build", "--release", "--target", target,
        "--manifest-path", str(MANIFEST), "-p", package, "--bin", binary,
        "--target-dir", str(TARGET_DIR),
    ]
    print("building:", " ".join(command), flush=True)
    subprocess.run(command, cwd=ROOT, env=env, check=True)
    built = TARGET_DIR / target / "release" / f"{binary}.wasm"
    shutil.copyfile(built, out / f"{name}.wasm")
