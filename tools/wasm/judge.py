"""The verdict on a boot of the WebAssembly kernel (stage WA2b, `boot.py`).

The boot passes when `init` announced every boot service ready in time:
one `INIT:READY name=<service> ticks=<n>` line each (`user/src/bin/init/ready.rs`,
written through the trace API), the runner ended because it had seen them
all (`WASM:BOOT:END:seen`), and nothing stopped a task or the kernel on the
way. `INIT:READY:LATE` is init's timeout path (a service that never said it
was ready, taken as ready after 5 s): it never counts, and it fails the
boot. Since WA2c the boot also waits for `logd`'s central subscriptions
(`LOGD:CENTRAL:READY`, their event rings shared with `messengerd` as a copy
per mapper) and fails on a buffer that could not be mapped. Since WA4a
it waits for the first `std` program: `init` starts the WASI fixture
`stdcheck` as `user` with `/tmp` as its preopen (`INIT:WASI:SPAWN:PASS`),
and the fixture passes every step (`WASI:STDCHECK:PASS`). Since WA4b it
waits for threads in a `std` program too: `init` starts `threadcheck`
(`INIT:WASI:THREADS:PASS`), which passes every step
(`WASI:THREADCHECK:PASS`). The lines are the kernel's console, which mirrors every program's
trace line (`user/src/trace.rs`), in the order the kernel wrote them.
"""

from __future__ import annotations

import re

#: The services the WA2 boot starts and judges (docs/arch-abstraction-plan.md,
#: the WA2 row), each announced ready by `init`, which starts them.
SERVICES = ("messengerd", "keyd", "confd", "accountsd", "logd")

#: Lines the boot must show besides the ready lines, with why: `logd`'s
#: subscriptions to the central broker stand (stage WA2c).
MILESTONES = {
    "LOGD:CENTRAL:READY": "logd's central subscriptions never stood",
    "INIT:WASI:SPAWN:PASS": "init did not start the WASI fixture",
    "WASI:STDCHECK:PASS": "the WASI fixture did not pass",
    "INIT:WASI:THREADS:PASS": "init did not start the WASI threads fixture",
    "WASI:THREADCHECK:PASS": "the WASI threads fixture did not pass",
}

RE_READY = re.compile(r"^INIT:READY name=([a-z0-9_-]+) ticks=(\d+)$")
RE_LATE = re.compile(r"^INIT:READY:LATE name=([a-z0-9_-]+)$")
RE_END = re.compile(r"^WASM:BOOT:END:([^:]+):threads=(\d+):peak=(\d+)$")
#: Lines that mean the kernel or a task stopped where it should not.
STOPS = (
    re.compile(r"^LazyOS PANIC: "),
    re.compile(r"^WASM:BOOT:TRAP:"),
    # A program the kernel stopped (`arch/wasm/program.rs`): it trapped,
    # did not instantiate, or had no module.
    re.compile(r"PROC:WASM:FAIL:"),
    # Unanchored, as the trap note below: posted straight from the host.
    re.compile(r"wasm: the program did not instantiate: "),
    # The host's own note of a program trap: the kernel's line above is
    # rate-limited and can be masked.
    # Unanchored: posted straight from the host, it can land after a
    # partial kernel line.
    re.compile(r"wasm: trap: "),
    # A shared buffer the kernel could not map (WA2b's refusal in a
    # program's space, or a copy with no room). What it broke shows as a
    # missing milestone; `logd`'s `CENTRAL:RETRY` alone is a retry, not a
    # failure.
    re.compile(r"map_page_in 0x[0-9a-f]+ failed"),
    # The WASI fixture's failed step, a spawn init could not make, or a
    # preopen the kernel could not open for it (stage WA4a).
    re.compile(r"WASI:STDCHECK:FAIL:"),
    re.compile(r"^INIT:WASI:SPAWN:FAIL"),
    # The threads fixture's failed step, or its spawn refused (WA4b).
    re.compile(r"WASI:THREADCHECK:FAIL:"),
    re.compile(r"^INIT:WASI:THREADS:FAIL"),
    # The page's launcher refused (WA4c): `init` starts it once `pkgd`
    # provisioned the core packages, so the services volume never does.
    re.compile(r"^INIT:WASI:LAUNCHER:FAIL"),
    re.compile(r"PROC:WASI:FAIL:"),
    re.compile(r"wasm: the program did not compile: "),
)


def expected() -> list[str]:
    """What the runner waits for (`boot.mjs --expect`): each service's
    ready line up to its tick count, then each milestone."""
    return [f"INIT:READY name={service} ticks=" for service in SERVICES] + list(MILESTONES)


def judge(text: str) -> tuple[dict[str, int], list[str]]:
    """Each service's ready tick, and every reason the boot fails."""
    lines = [line.strip() for line in text.splitlines()]
    ready: dict[str, int] = {}
    problems = []
    for line in lines:
        if match := RE_READY.match(line):
            ready.setdefault(match.group(1), int(match.group(2)))
        elif match := RE_LATE.match(line):
            if match.group(1) in SERVICES:
                problems.append(f"{match.group(1)} never announced itself (INIT:READY:LATE)")
        elif any(stop.search(line) for stop in STOPS):
            problems.append(f"stopped: {line}")
    for service in SERVICES:
        if service not in ready:
            problems.append(f"no `INIT:READY name={service}` line")
    for milestone, why in MILESTONES.items():
        if not any(line.startswith(milestone) for line in lines):
            problems.append(f"no `{milestone}` line: {why}")
    ends = [m for line in lines if (m := RE_END.match(line))]
    if not ends:
        problems.append("the runner never printed WASM:BOOT:END (it was killed?)")
    elif ends[-1].group(1) != "seen":
        problems.append(f"the boot ended without every ready line ({ends[-1].group(1)})")
    return ready, problems
