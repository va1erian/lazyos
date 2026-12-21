"""The judge of the page's boot (stage WA3, `tools/wasm/browser.py`).

It reads what one headless-browser run left: the console (`WASM:*` lines
from the driver, and the kernel's), the driver's JSON report and the
screenshots, and returns the problems. Pure functions over text, a dict and
decoded pixels, so `test_browser_judge.py` checks it without a browser.

What a pass means: the compositor came up with its demo clients; the
pointer the page sent reached `inputd` at the pixel the page named, with
the button press and release; the keys typed reached it as text; the
canvas equals the kernel's framebuffer pixel for pixel; the screenshots
show a desktop (`pngstats`) and the click changed the window clicked; and
nothing panicked, trapped or was dropped. Since WA4c the page's apps are
packages: `pkgd` installs the wasm32 core packages, `init` starts the
launcher once it has, and the launcher asks `init` to launch each, so each
app comes up through `init.Launch` (its label stamped, its preopens derived
from its manifest), reports `UP` and its memory, and draws; no label
refusal, no preopen missing.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from judge import STOPS  # noqa: E402

# The script the harness runs, and what the judge expects of it: the
# compositor and both demo windows up, every core package launched and up
# (their windows cover the demo's), a click on the second demo window's
# title bar at `RAISE` to raise it, a move to `POINT`, a click there (in its
# checkerboard) and `TYPED` typed into it. `inputd` only takes the pointer
# once the launcher runs, so the demo is clicked last.
RAISE = (600, 58)
POINT = (600, 200)
TYPED = "ab"
# The wasm32 core packages (`tools/wasm/packages.py`), each app's trace
# channel and how many preopens its manifest gives it: the install
# directory, and `/docs` for Docs, `/proc` for Settings.
APPS = (
    ("os.lazy.calc", "CALC", 1),
    ("os.lazy.docs", "DOCS", 2),
    ("os.lazy.paint", "PAINT", 1),
    ("os.lazy.pictures", "LRPLAY", 1),
    ("os.lazy.settings", "SETTINGS", 2),
)
LAUNCHED = f"MSGCTL:LAUNCH:CORE:DONE launched={len(APPS)} failed=0"
# With the apps up no one colour (the desktop's) fills this much of the
# screen; two demo windows alone leave it at about 80%.
APPS_COMMON_MAX = 0.6
SCRIPT = [
    {"wait_for": "XDEMO:UP:PASS", "seconds": 400},
    # The launches: the driver marks when each line was first seen
    # (`summary`), whenever that was.
    {"wait_for": "INIT:WASI:LAUNCHER:PASS", "seconds": 240},
    {"wait_for": "MSGCTL:LAUNCH:CORE:DONE", "seconds": 240},
    *({"wait_for": f"{channel}:UP:PASS", "seconds": 240} for _, channel, _ in APPS),
    {"wait_for": "XUID:POINTER:INPUTD", "seconds": 120},
    {"wait": 3000},
    {"compare": "app"},
    {"shot": "app.png"},
    {"click": list(RAISE)},
    {"wait_for": f"INPUTD:POINTER x={RAISE[0]} y={RAISE[1]} buttons=0x1", "seconds": 30},
    {"wait": 1000},
    {"compare": "desktop"},
    {"shot": "desktop.png"},
    {"move": list(POINT)},
    {"wait_for": f"INPUTD:POINTER x={POINT[0]} y={POINT[1]} buttons=0x0", "seconds": 30},
    {"click": list(POINT)},
    {"wait_for": f"INPUTD:POINTER x={POINT[0]} y={POINT[1]} buttons=0x1", "seconds": 30},
    {"type": TYPED},
    {"wait_for": f"INPUTD:TEXT u+{ord(TYPED[-1]):x}", "seconds": 30},
    {"wait": 500},
    {"compare": "input"},
    {"shot": "input.png"},
]
SHOTS = ("desktop.png", "input.png", "app.png")
COMPARES = ("desktop", "input", "app")

# The second demo window's checkerboard (screen pixels, below its status
# band): the click moves its palette on a step, so most of it changes.
CLICKED = (436, 120, 786, 285)
CLICKED_CHANGE = 0.5

WIDTH, HEIGHT = 1024, 768

# The boot judge's stops (a panic, a program that trapped or did not
# start, a refused map), and the page's and the driver's own: a run that
# ended at all (the machine never ends on its own), a page error, a driver
# that failed or timed out, and input the kernel was told was lost (the page
# gave up on its queue: `platform::web::input`'s `WEB:INPUT:DROP`).
RE_FATAL = [
    *STOPS,
    re.compile(r"LazyOS PANIC"),
    re.compile(r"WEB:INPUT:DROP"),
    re.compile(r"WASM:PAGE:(FAIL|EXCEPTION|END)"),
    re.compile(r"WASM:BROWSER:(FAIL|TIMEOUT)"),
    # A call a package's label refused (its manifest is short), a launch
    # whose preopens could not be derived or named a missing path, a
    # launch the launcher saw fail, a provisioning pass that failed one.
    re.compile(r"LABEL:DENY"),
    re.compile(r"INIT:LAUNCH:PREOPENS:FAIL"),
    re.compile(r"INIT:LAUNCH:PREOPEN:MISSING"),
    re.compile(r"MSGCTL:LAUNCH:CORE:FAIL"),
    re.compile(r"PKGD:PROVISION:DONE .*failed=[1-9]"),
]
RE_COMPARE = re.compile(r"^WASM:PAGE:COMPARE:([^:]+):differ=(-?\d+)$")
RE_MEMORY = re.compile(r"\b([A-Z]+):WASM:MEM pages=(\d+) bytes=(\d+)")

PRESSED = f"INPUTD:POINTER x={POINT[0]} y={POINT[1]} buttons=0x1"
RELEASED = f"INPUTD:POINTER x={POINT[0]} y={POINT[1]} buttons=0x0"
REQUIRED = [
    "XUID:UP:PASS",
    "XDEMO:UP:PASS",
    "INPUTD:READY",
    "XUID:POINTER:INPUTD",
    RELEASED,
    PRESSED,
]
REQUIRED += [f"INPUTD:TEXT u+{ord(char):x}" for char in TYPED]
REQUIRED += ["PKGD:PROVISION:DONE", "INIT:WASI:LAUNCHER:PASS", LAUNCHED]
for _package, _channel, _preopens in APPS:
    REQUIRED += [
        f"INIT:LAUNCH:PREOPENS app={_package} n={_preopens}",
        f"INIT:LAUNCH:PASS app={_package}",
        f"PKGD:LAUNCH:LABEL app:{_package}",
        f"{_channel}:UP:PASS",
        f"{_channel}:WASM:MEM",
    ]
REQUIRED.append("WASM:BROWSER:END:ok")


def seen(wanted: str, lines: list[str]) -> bool:
    """Whether a line holds `wanted` as whole words: not inside a longer
    token on either side (`n=1` is not `n=10`, an id not a longer id)."""
    pattern = re.compile(r"(?<![A-Za-z0-9_.])" + re.escape(wanted) + r"(?=\s|$)")
    return any(pattern.search(line) for line in lines)


def has(line: str, wanted: str) -> bool:
    """Whether `line` holds `wanted` as a whole value: followed by a space
    or the line's end, so `buttons=0x1` is not found in `buttons=0x10`
    (`browser.mjs`'s `waitFor` matches the same way)."""
    return re.search(re.escape(wanted) + r"(?:\s|$)", line) is not None


def stop_lines(text: str) -> list[str]:
    """The driver's own lines saying why it stopped (a failure or its time
    running out), for a run that left no report."""
    return [line for line in text.splitlines() if re.match(r"WASM:BROWSER:(FAIL|TIMEOUT)", line)]


def judge_log(text: str) -> list[str]:
    """Problems in the console: a fatal line, a missing one, a comparison
    that found the canvas and the framebuffer apart."""
    problems = []
    lines = text.splitlines()
    for line in lines:
        if any(pattern.search(line) for pattern in RE_FATAL):
            problems.append(f"fatal line: {line}")
    for wanted in REQUIRED:
        if not seen(wanted, lines):
            problems.append(f"missing line: {wanted}")
    # The move leaves a released line before the click: the release must
    # come after the press.
    pressed = [at for at, line in enumerate(lines) if has(line, PRESSED)]
    if pressed and not any(has(line, RELEASED) for line in lines[pressed[0] + 1:]):
        problems.append("the button was pressed and never released")
    compared = {}
    for line in lines:
        found = RE_COMPARE.match(line)
        if found:
            compared[found.group(1)] = int(found.group(2))
    for name in COMPARES:
        if name not in compared:
            problems.append(f"no comparison of the canvas: {name}")
        elif compared[name] != 0:
            problems.append(f"canvas differs from the framebuffer at {name}: {compared[name]} pixels")
    return problems


def judge_report(report: dict) -> list[str]:
    """Problems in the driver's report: a failed run, a page that was not
    cross-origin isolated, a page that drew nothing, input the page
    dropped."""
    problems = []
    if not report.get("ok"):
        problems.append(f"the driver failed: {report.get('error', 'no error given')}")
        return problems
    # Shared memory needs COOP/COEP; the driver asks the page itself, in
    # every browser, rather than trusting the headers it sent.
    if report.get("isolated") is not True:
        problems.append("the page was not cross-origin isolated")
    page = report.get("page") or {}
    if page.get("outcome") is not None:
        problems.append(f"the machine ended: {page['outcome']}")
    screen = page.get("screen")
    # The first frame copies the whole screen; a page that copied no row
    # after it drew no damage.
    if not screen or screen.get("frames", 0) < 2 or screen.get("rows", 0) <= HEIGHT:
        problems.append("the page drew no damage after its first frame")
    sent = page.get("input")
    if not sent or sent.get("sent", 0) == 0:
        problems.append("the page sent no input")
    elif sent.get("dropped", 0) != 0:
        problems.append(f"the page dropped {sent['dropped']} input records")
    return problems


def changed(before: tuple, after: tuple, box: tuple) -> float:
    """The share of pixels in `box` (x0, y0, x1, y1) that differ between two
    decoded images (`pngstats.decode_png`: width, height, channels, bytes)."""
    width, _, channels, first = before
    _, _, _, second = after
    x0, y0, x1, y1 = box
    total = differ = 0
    for y in range(y0, y1):
        for x in range(x0, x1):
            at = (y * width + x) * channels
            total += 1
            differ += first[at:at + 3] != second[at:at + 3]
    return differ / total if total else 0.0


def most_common_share(image: tuple) -> float:
    """The share of the screen the most common colour of a decoded image
    fills."""
    width, height, channels, data = image
    counts: dict = {}
    for at in range(0, width * height * channels, channels):
        colour = data[at:at + 3]
        counts[colour] = counts.get(colour, 0) + 1
    return max(counts.values()) / (width * height)


def judge_pixels(before: tuple, after: tuple, app: tuple) -> list[str]:
    """Problems in the three screenshots (decoded): a size that is not the
    screen's, a click that left the window it landed on as it was, or apps
    that left the screen mostly desktop."""
    for image in (before, after, app):
        if image[:2] != (WIDTH, HEIGHT):
            return [f"a screenshot is {image[0]}x{image[1]}, not {WIDTH}x{HEIGHT}"]
    problems = []
    share = changed(before, after, CLICKED)
    if share < CLICKED_CHANGE:
        problems.append(f"the click changed {share:.0%} of the clicked window,"
                        f" under {CLICKED_CHANGE:.0%}")
    common = most_common_share(app)
    if common > APPS_COMMON_MAX:
        problems.append(f"one colour fills {common:.0%} of the screen with the apps up,"
                        f" over {APPS_COMMON_MAX:.0%}")
    return problems


def app_memory(text: str) -> dict:
    """Each app's memory at its first frame, as it reported it, by channel."""
    found = {}
    for line in text.splitlines():
        match = RE_MEMORY.search(line)
        if match and match.group(1) not in found:
            mib = int(match.group(3)) / (1 << 20)
            found[match.group(1)] = f"{mib:.1f} MiB ({match.group(2)} pages)"
    return found


def summary(report: dict) -> dict:
    """The page's numbers, for the record: the browser, draw cost and wake-to-canvas
    (median and worst, ms), input to the next draw, frames and rows."""
    page = report.get("page") or {}
    screen = page.get("screen") or {}

    def spread(samples: list) -> str:
        if not samples:
            return "n/a"
        ordered = sorted(samples)
        return f"median {ordered[len(ordered) // 2]:.2f} max {ordered[-1]:.2f} (n={len(ordered)})"

    marks = report.get("marks") or {}
    started = marks.get("INIT:WASI:LAUNCHER:PASS")
    ups = {channel: marks.get(f"{channel}:UP:PASS") for _, channel, _ in APPS}
    return {
        "browser": report.get("browser", "unknown"),
        "launcher_to_up_ms": {
            channel: up - started if started is not None and up is not None else "n/a"
            for channel, up in ups.items()
        },
        "frames": screen.get("frames", 0),
        "rows": screen.get("rows", 0),
        "draw_ms": spread(screen.get("drawMs", [])),
        "wake_to_canvas_ms": spread(screen.get("wakeMs", [])),
        "input_to_draw_ms": spread(page.get("inputToPixelMs", [])),
    }
