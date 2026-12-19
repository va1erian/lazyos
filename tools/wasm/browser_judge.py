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
nothing panicked, trapped or was dropped. Since WA4b2 the first xui app,
the Calculator (a WASI program `init` starts as `user`), comes up through
the compositor too: its keypad is clicked to `7 + 2 =`, it reports the
result, and its display changed.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from judge import STOPS  # noqa: E402

# The script the harness runs, and what the judge expects of it: the
# compositor, both demo windows and the Calculator up, a move to `POINT`, a
# click there (on the second demo window), `TYPED` typed into it, then the
# Calculator's keys `CALC_KEYS` clicked.
POINT = (600, 200)
TYPED = "ab"
# The Calculator's window opens third, cascaded below the first demo
# window: its keys' centres on the screen, and the sum they make.
CALC_KEYS = {"7": (185, 343), "+": (366, 441), "2": (245, 441), "=": (366, 490)}
CALC_RESULT = "CALC:RESULT:9"
# Its display (screen pixels): the sum replaces the 0 there.
CALC_DISPLAY = (160, 180, 392, 260)
CALC_CHANGE = 0.005
SCRIPT = [
    {"wait_for": "XDEMO:UP:PASS", "seconds": 240},
    # The app's start: the driver marks when init's spawn line and the
    # app's first frame were seen (`summary`).
    {"wait_for": "INIT:WASI:APP:PASS", "seconds": 240},
    {"wait_for": "CALC:UP:PASS", "seconds": 240},
    {"wait_for": "XUID:POINTER:INPUTD", "seconds": 120},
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
    *({"click": list(at)} for at in CALC_KEYS.values()),
    {"wait_for": CALC_RESULT, "seconds": 30},
    {"wait": 500},
    {"compare": "app"},
    {"shot": "app.png"},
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
]
RE_COMPARE = re.compile(r"^WASM:PAGE:COMPARE:([^:]+):differ=(-?\d+)$")
RE_MEMORY = re.compile(r"CALC:WASM:MEM pages=(\d+) bytes=(\d+)")

PRESSED = f"INPUTD:POINTER x={POINT[0]} y={POINT[1]} buttons=0x1"
RELEASED = f"INPUTD:POINTER x={POINT[0]} y={POINT[1]} buttons=0x0"
REQUIRED = [
    "XUID:UP:PASS",
    "XDEMO:UP:PASS",
    "INPUTD:READY",
    "XUID:POINTER:INPUTD",
    RELEASED,
    PRESSED,
] + [f"INPUTD:TEXT u+{ord(char):x}" for char in TYPED] + [
    "INIT:WASI:APP:PASS",
    "CALC:UP:PASS",
    CALC_RESULT,
    "WASM:BROWSER:END:ok",
]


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
        if not any(has(line, wanted) for line in lines):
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


def judge_pixels(before: tuple, after: tuple, app: tuple) -> list[str]:
    """Problems in the three screenshots (decoded): a size that is not the
    screen's, a click that left the window it landed on as it was, or a sum
    the Calculator's display did not show."""
    for image in (before, after, app):
        if image[:2] != (WIDTH, HEIGHT):
            return [f"a screenshot is {image[0]}x{image[1]}, not {WIDTH}x{HEIGHT}"]
    problems = []
    share = changed(before, after, CLICKED)
    if share < CLICKED_CHANGE:
        problems.append(f"the click changed {share:.0%} of the clicked window,"
                        f" under {CLICKED_CHANGE:.0%}")
    shown = changed(after, app, CALC_DISPLAY)
    if shown < CALC_CHANGE:
        problems.append(f"the Calculator's keys changed {shown:.1%} of its display,"
                        f" under {CALC_CHANGE:.1%}")
    return problems


def app_memory(text: str) -> str:
    """The Calculator's memory at its first frame, as it reported it."""
    for line in text.splitlines():
        found = RE_MEMORY.search(line)
        if found:
            return f"{int(found.group(2)) / (1 << 20):.1f} MiB ({found.group(1)} pages)"
    return "n/a"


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
    spawned, up = marks.get("INIT:WASI:APP:PASS"), marks.get("CALC:UP:PASS")
    return {
        "browser": report.get("browser", "unknown"),
        "app_spawn_to_up_ms": up - spawned if spawned is not None and up is not None else "n/a",
        "frames": screen.get("frames", 0),
        "rows": screen.get("rows", 0),
        "draw_ms": spread(screen.get("drawMs", [])),
        "wake_to_canvas_ms": spread(screen.get("wakeMs", [])),
        "input_to_draw_ms": spread(page.get("inputToPixelMs", [])),
    }
