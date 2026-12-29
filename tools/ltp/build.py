#!/usr/bin/env python3
"""Build the Linux Test Project for LazyOS and stage it for the image (`LAZYOS_LTP=1`).

LTP's `runtest/syscalls` tests and its Open POSIX Test Suite, from the pinned
release, as static musl programs (`build-ltp.sh`), staged with the test list in
`target/ltp/root`, which `build_support/ltp_embed.rs` places on the image.

    python tools/ltp/build.py             # build when the inputs changed, then stage
    python tools/ltp/build.py --rebuild   # build again
    python tools/ltp/build.py --native    # with this host's musl-gcc

It builds in a pinned Ubuntu container: another GCC or musl compiles other tests
and answers some differently, and `expected.tsv` was recorded with this one. A
Linux host without Docker uses its own `musl-gcc` (Debian and Ubuntu:
`musl-tools`) and says so. About five minutes on four cores, once. LTP is GPL-2.0-or-later; nothing of it is committed or shipped.
"""

from __future__ import annotations

import argparse
import hashlib
import os
import platform
import shutil
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
sys.path.insert(0, str(HERE))
sys.path.append(str(ROOT / "tools"))
sys.path.append(str(ROOT / "tools" / "doom"))
import fetch  # noqa: E402  (tools/doom/fetch.py: pinned, verified downloads)
import lazyos_target  # noqa: E402  (tools/lazyos_target.py: the target table)
import outfile  # noqa: E402  (tools/outfile.py: write only changed bytes)
import runcfg  # noqa: E402
import testlist  # noqa: E402

VERSION = "20260930"
SHA256 = "b9837481134fa6eabce91c2fba57d96695f81360468f83e11e6982584ad4d29d"
URL = (f"https://github.com/linux-test-project/ltp/releases/download/{VERSION}/"
       f"ltp-full-{VERSION}.tar.xz")
#: ubuntu:24.04; the tests it builds are the ones a CI runner builds.
DOCKER_IMAGE = "ubuntu@sha256:541f4bc68ba6724c7bbf055e3f8e9fd1be134f690a5521a22e7904249ed82f09"
DOCKER_TIMEOUT_SECONDS = 3600

OUT = ROOT / "target" / "ltp"
STAGE = OUT / "root"
STAMP = OUT / "stage.stamp"
SCRIPT = HERE / "build-ltp.sh"
EXCLUDE = HERE / "exclude.tsv"
KCONFIG = HERE / "kconfig"
NOT_BUILT = OUT / "notbuilt.tsv"


def log(message: str) -> None:
    print(f"ltp: {message}", file=sys.stderr, flush=True)


def inputs_stamp(native: bool) -> str:
    """A digest of what decides the compiled programs."""
    digest = hashlib.sha256(SHA256.encode())
    digest.update(b"native" if native else DOCKER_IMAGE.encode())
    digest.update(" ".join(lazyos_target.current().c_flags).encode())
    for path in (SCRIPT, EXCLUDE):
        digest.update(path.read_bytes().replace(b"\r\n", b"\n"))
    return digest.hexdigest()


def docker_runs() -> bool:
    """Whether there is a Docker daemon to build with."""
    return shutil.which("docker") is not None and subprocess.run(
        ["docker", "info"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode == 0


def native_host() -> bool:
    """Whether this host can build: Linux on the guest's CPU, with musl-gcc."""
    return (platform.system() == "Linux"
            and platform.machine() == lazyos_target.current().name
            and shutil.which("musl-gcc") is not None
            and Path("/usr/include/linux").is_dir())


def build_native(tarball: Path, jobs: int) -> bool:
    command = ["bash", str(SCRIPT), str(tarball), str(OUT / "work"), str(STAGE), str(jobs),
               str(EXCLUDE), *lazyos_target.current().c_flags]
    return subprocess.run(command, cwd=ROOT).returncode == 0


def build_docker(tarball: Path, jobs: int) -> bool:
    OUT.mkdir(parents=True, exist_ok=True)
    command = ["docker", "run", "--rm", "--platform", "linux/amd64", "-e", "LTP_CONTAINER=1"]
    # A proxied host (CI, a cloud session) needs its proxy inside too.
    proxies = [name for name in ("http_proxy", "https_proxy", "HTTP_PROXY", "HTTPS_PROXY")
               if name in os.environ]
    if proxies:
        command += ["--network", "host"]
    for name in proxies:
        command += ["-e", name]
    # Built inside the container's own disk (/work), not on the bind mount: thousands
    # of small files on a Windows or macOS mount are many times slower.
    inner = ('tr -d "\\r" </cfg/build-ltp.sh >/tmp/build.sh && '
             'bash /tmp/build.sh /dl.tar.xz /work /stage "$@" && '
             'rm -rf /out/root && cp -r /stage /out/root && '
             'if [ -n "$OWNER" ]; then chown -R "$OWNER" /out/root; fi')
    owner = f"{os.getuid()}:{os.getgid()}" if hasattr(os, "getuid") else ""
    command += ["-e", f"OWNER={owner}",
                "-v", f"{tarball}:/dl.tar.xz:ro", "-v", f"{HERE}:/cfg:ro", "-v", f"{OUT}:/out",
                DOCKER_IMAGE, "bash", "-c", inner, "_", str(jobs), "/cfg/exclude.tsv",
                *lazyos_target.current().c_flags]
    return subprocess.run(command, timeout=DOCKER_TIMEOUT_SECONDS).returncode == 0


def stage_lists() -> int:
    """Write what the runner reads beside the programs; the number of tests."""
    outfile.write_if_changed(STAGE / "kconfig", KCONFIG.read_bytes().replace(b"\r\n", b"\n"))
    outfile.write_if_changed(STAGE / "run.cfg", runcfg.block([], 0))
    tests, missing = testlist.collect(STAGE, testlist.excluded(EXCLUDE.read_text("utf-8")))
    NOT_BUILT.write_text("".join(f"{name}\t{why}\n" for name, why in missing), "utf-8")
    # Last: the image build watches it.
    listing = "".join(f"{name}\t{command}\n" for name, command in tests)
    outfile.write_if_changed(STAGE / "tests.list", listing.encode())
    return len(tests)


def ensure(rebuild: bool = False, native: bool = False, jobs: int = 6) -> bool:
    """Build (unless current) and stage; whether the stage is usable."""
    if not native and not docker_runs():
        log("Docker does not run: building with this host's musl-gcc, whose results "
            "may differ from expected.tsv")
        native = True
    stamp = inputs_stamp(native)
    current = STAMP.is_file() and STAMP.read_text() == stamp and STAGE.is_dir()
    if rebuild or not current:
        STAMP.unlink(missing_ok=True)
        tarball = OUT / f"ltp-full-{VERSION}.tar.xz"
        if not fetch.download(URL, tarball, SHA256, log=log):
            return False
        log(f"building LTP {VERSION} (about five minutes)")
        if native and not native_host():
            log("this host cannot build it: start Docker, or install musl-tools and "
                "linux-libc-dev on Linux")
            return False
        if not (build_native if native else build_docker)(tarball, jobs):
            log("the build failed")
            return False
        # A new date on the list tells the image build about the new programs.
        (STAGE / "tests.list").unlink(missing_ok=True)
        STAMP.write_text(stamp)
    log(f"{stage_lists()} tests staged in {STAGE}")
    return True


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--rebuild", action="store_true", help="build even if up to date")
    parser.add_argument("--native", action="store_true",
                        help="build with this host's musl-gcc, not in the container")
    parser.add_argument("--jobs", type=int, default=6, help="compiler processes (default 6)")
    args = parser.parse_args()
    return 0 if ensure(args.rebuild, args.native, args.jobs) else 1


if __name__ == "__main__":
    raise SystemExit(main())
