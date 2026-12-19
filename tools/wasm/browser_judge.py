"""The judge of the page's boot (stage WA3, `tools/wasm/browser.py`).

It reads what one headless-browser run left: the console (`WASM:*` lines
from the driver, and the kernel's), the driver's JSON report and the
screenshots, and returns the problems. Pure functions over text, a dict and
decoded pixels, so `test_browser_judge.py` checks it without a browser.

What a pass means since WA3b: the page boots to the login screen, as a
desktop image does (`logind` has `init` start the greeter as `_greeter`);
the script types a name and a wrong password, which `logind` refuses
(`bad-secret`) and the greeter says so, then the right one, which opens a
session: `init` launches LazyShell into it as `user`, stops the greeter,
and the shell comes up with its taskbar and Start menu. Every core package
(`pkgd` installs the wasm32 ones) is then launched from that menu, as a
person would, through `init.Launch` with its label and the preopens its
manifest gives, and reports `UP` and its memory. The pointer the page sent
reached `inputd` at the pixel named, with the button pressed and released,
and the name typed reached it as text; the canvas equals the kernel's
framebuffer at every shot; the shots pass `pngstats` and show the greeter
give way to the desktop and the apps draw; nothing panicked, trapped, was
dropped or refused by a label.

The elements are found by name (`host/pointer.mjs`, the guest's `UI:`
lines, as the QEMU sessions click them): the login window's centre plus
the offsets of `tools/screenshot/examples/login_logout.json`, the start
button and the menu rows.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from judge import STOPS  # noqa: E402

LOGIN = "Log in"
# Inside the login window (its content's centre plus these), as on the PC.
NAME_FIELD = (27, -63)
PASSWORD_FIELD = (27, -25)
LOGIN_BUTTON = (-43, 13)
USER, WRONG, SECRET = "user", "wrong", "lazy"
# The wasm32 core packages (`tools/wasm/packages.py`): each app's system
# name, its Start-menu category and row, its trace channel and how many
# preopens its manifest gives it (the install directory, and `/docs` for
# Docs, `/proc` for Settings).
APPS = (
    ("os.lazy.calc", "Accessories", "Calculator", "CALC", 1),
    ("os.lazy.docs", "Office", "Docs", "DOCS", 2),
    ("os.lazy.paint", "Graphics", "Paint", "PAINT", 1),
    ("os.lazy.pictures", "Graphics", "Picture Viewer", "LRPLAY", 1),
    ("os.lazy.settings", "System", "Settings", "SETTINGS", 2),
)
# LazyShell's preopens (`init/apps.rs`, `SHELL_DIRS`): the home, `/apps`,
# `/system/share` and `/system/etc`.
SHELL_PREOPENS = 4
# The login's lines, refused before accepted.
REFUSED = [f"LOGIN:DENIED:PASS user={USER} reason=bad-secret",
           f"GREETER:LOGIN:FAIL user={USER} errno=13"]
ACCEPTED = [f"GREETER:LOGIN:PASS user={USER} session=1",
            f"LOGIN:OK:PASS user={USER} uid=1000 session=1"]
# With the apps up no one colour (the desktop's) fills this much of the
# screen.
APPS_COMMON_MAX = 0.6


def at(offset: tuple) -> dict:
    """The login window's point `offset` from its centre."""
    return {"window": LOGIN, "offset": list(offset)}


def typed(text: str) -> list:
    """Keys, then a pause: a click sent at once can reach the guest before
    the last key (the page's keys and its pointer are two DOM streams)."""
    return [{"type": text}, {"wait": 800}]


def launch(category: str, row: str, package: str, channel: str) -> list:
    """Open the Start menu, the category, and click the app's row."""
    return [
        {"click_at": {"target": "taskbar:start"}, "until": "SHELL:MENU:OPEN", "seconds": 60,
         "retries": 2},
        {"click_at": {"menu": category}, "until": f"SHELL:SUBMENU:OPEN category={category.lower()}",
         "seconds": 60, "retries": 2},
        {"click_at": {"menu": row}, "until": f"INIT:LAUNCH:PASS app={package}", "seconds": 60,
         "retries": 1},
        {"wait_for": f"{channel}:UP:PASS", "seconds": 240},
        {"wait": 500},
    ]


SCRIPT = [
    {"wait_for": "GREETER:UP:PASS", "seconds": 400},
    {"wait_for": "XUID:POINTER:INPUTD", "seconds": 120},
    {"wait": 1500},
    {"compare": "login"},
    {"shot": "login.png"},
    {"click_at": at(NAME_FIELD)},
    *typed(USER),
    {"click_at": at(PASSWORD_FIELD)},
    *typed(WRONG),
    {"compare": "typed"},
    {"shot": "typed.png"},
    {"click_at": at(LOGIN_BUTTON), "until": "GREETER:LOGIN:FAIL", "seconds": 120},
    {"wait": 1000},
    {"compare": "refused"},
    {"shot": "refused.png"},
    {"click_at": at(PASSWORD_FIELD)},
    *typed(SECRET),
    {"click_at": at(LOGIN_BUTTON), "until": "GREETER:LOGIN:PASS", "seconds": 120},
    {"wait_for": "SHELL:UP:PASS", "seconds": 240},
    {"wait_for": "SHELL:DESKTOP:PASS", "seconds": 120},
    {"wait": 2000},
    {"compare": "desktop"},
    {"shot": "desktop.png"},
    *(step for package, category, row, channel, _ in APPS
      for step in launch(category, row, package, channel)),
    {"wait": 2000},
    {"compare": "apps"},
    {"shot": "apps.png"},
]
SHOTS = ("login.png", "typed.png", "refused.png", "desktop.png", "apps.png")
COMPARES = ("login", "typed", "refused", "desktop", "apps")

WIDTH, HEIGHT = 1024, 768
# LazyShell's taskbar: the bottom rows of the screen.
TASKBAR = (0, HEIGHT - 28, WIDTH, HEIGHT)
# What a shot's region must change by to count as drawn anew.
CHANGED_MIN = 0.5
# The band of the login window the refusal's message is drawn in, from the
# window's centre (rows 62 to 73 below it in Chrome and Firefox): under the
# Log in button, so neither the pointer on the button nor the cleared
# password field reaches it. The message changes a few percent of it.
MESSAGE_ROWS = (45, 85)
MESSAGE_MIN = 0.02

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
    # provisioning pass that failed one.
    re.compile(r"LABEL:DENY"),
    re.compile(r"INIT:LAUNCH:PREOPENS:FAIL"),
    re.compile(r"INIT:LAUNCH:PREOPEN:MISSING"),
    re.compile(r"PKGD:PROVISION:DONE .*failed=[1-9]"),
    # A session that could not start, an automatic login (the page has
    # none), a login screen or shell that failed a step.
    re.compile(r"LOGIN:DENIED:PASS .*reason=(spawn-failed|no-accounts|slowed)"),
    re.compile(r"LOGIN:(GRAPHICAL|AUTOLOGIN|LOGOUT):FAIL"),
    re.compile(r"LOGIN:AUTOLOGIN"),
    re.compile(r"GREETER:(BUILD|SETUP)"),
    re.compile(r"SHELL:(?:[A-Z]+:)*FAIL\b"),
    # A core app that failed to start or kept failing (LazyShell's failure
    # notice; the system services the page does not ship are not packages).
    re.compile(r"SHELL:FAILURE app=os\.lazy\."),
]
RE_COMPARE = re.compile(r"^WASM:PAGE:COMPARE:([^:]+):differ=(-?\d+)$")
RE_MEMORY = re.compile(r"\b([A-Z]+):WASM:MEM pages=(\d+) bytes=(\d+)")
RE_WINDOW = re.compile(r"UI:RECT x=(-?\d+) y=(-?\d+) w=(\d+) h=(\d+) name=window:(.*)$")

REQUIRED = [
    "XUID:UP:PASS",
    "INPUTD:READY",
    "XUID:POINTER:INPUTD",
    "PKGD:PROVISION:DONE",
    "LOGIN:GREETER:PASS",
    "INIT:LAUNCH:PASS app=greeter",
    "GREETER:UP:PASS",
    *REFUSED,
    *ACCEPTED,
    f"LOGIN:GRAPHICAL:PASS user={USER} session=1 app=lazyshell",
    f"INIT:LAUNCH:PREOPENS app=lazyshell n={SHELL_PREOPENS}",
    "INIT:LAUNCH:PASS app=lazyshell",
    "INIT:STOP:PASS app=greeter",
    "SHELL:UP:PASS",
    "SHELL:DESKTOP:PASS",
    "SHELL:MENU:OPEN",
]
for _package, _category, _row, _channel, _preopens in APPS:
    REQUIRED += [
        f"SHELL:SUBMENU:OPEN category={_category.lower()}",
        f"INIT:LAUNCH:PREOPENS app={_package} n={_preopens}",
        f"INIT:LAUNCH:PASS app={_package}",
        f"PKGD:LAUNCH:LABEL app:{_package}",
        f"{_channel}:UP:PASS",
        f"{_channel}:WASM:MEM",
    ]
REQUIRED.append("WASM:BROWSER:END:ok")


# An `inputd` trace line that names a character or a key's symbol.
RE_INPUT_NAMED = re.compile(r"INPUTD:(?:TEXT u\+|KEY .*\bsym=0x)([0-9a-f]+)\b")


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
    problems += judge_pointer(lines)
    problems += judge_order(lines)
    problems += judge_secrets(lines)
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


def window_rect(lines: list[str], title: str) -> tuple | None:
    """The newest screen rectangle (x0, y0, x1, y1) `xuid` gave the
    window titled `title` (`UI:RECT name=window:<title>`)."""
    found = None
    for line in lines:
        match = RE_WINDOW.search(line)
        if match and match.group(5).strip() == title:
            x, y, w, h = (int(n) for n in match.groups()[:4])
            found = (x, y, x + w, y + h)
    return found


def judge_pointer(lines: list[str]) -> list[str]:
    """The click on the name field reached `inputd` at the pixel the page
    named (the login window's centre plus the offset), pressed and then
    released."""
    rect = window_rect(lines, LOGIN)
    if rect is None:
        return [f"no UI:RECT for the window {LOGIN!r}"]
    x = (rect[0] + rect[2]) // 2 + NAME_FIELD[0]
    y = (rect[1] + rect[3]) // 2 + NAME_FIELD[1]
    pressed = f"INPUTD:POINTER x={x} y={y} buttons=0x1"
    released = f"INPUTD:POINTER x={x} y={y} buttons=0x0"
    first = next((at for at, line in enumerate(lines) if has(line, pressed)), None)
    if first is None:
        return [f"missing line: {pressed}"]
    if not any(has(line, released) for line in lines[first + 1:]):
        return ["the button was pressed and never released"]
    return []


def judge_secrets(lines: list[str]) -> list[str]:
    """The keys typed into the login screen reached `inputd` and its trace
    never named them: one `INPUTD:TEXT secret` line per character typed
    (the name and both passwords), and no line naming a character of either
    password as text (`u+<hex>`) or as a key (`sym=<hex>`)."""
    problems = []
    typed_count = len(USER) + len(WRONG) + len(SECRET)
    hidden = sum(1 for line in lines if line.startswith("INPUTD:TEXT secret"))
    if hidden < typed_count:
        problems.append(f"{hidden} redacted INPUTD:TEXT lines for the {typed_count} keys typed"
                        " into the login screen")
    named = {f"{ord(char):x}" for char in WRONG + SECRET}
    for line in lines:
        found = RE_INPUT_NAMED.search(line)
        if found and found.group(1) in named:
            problems.append(f"a password's character on serial: {line}")
    return problems


def judge_order(lines: list[str]) -> list[str]:
    """The wrong password was refused before the right one was taken."""
    def first(wanted: str) -> int | None:
        return next((at for at, line in enumerate(lines) if wanted in line), None)

    refused = [first(line) for line in REFUSED]
    accepted = [first(line) for line in ACCEPTED]
    if None in refused or None in accepted:
        return []  # a missing line is said as such
    if max(refused) > min(accepted):
        return ["the login was accepted before the wrong password was refused"]
    return []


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


def message_band(window: tuple) -> tuple:
    """The rows of the login window (x0, y0, x1, y1) that hold the
    refusal's message, clipped to the window."""
    x0, y0, x1, y1 = window
    centre = (y0 + y1) // 2
    top, bottom = MESSAGE_ROWS
    return x0, max(y0, centre + top), x1, min(y1, centre + bottom)


def judge_pixels(login: tuple, typed: tuple, refused: tuple, desktop: tuple, apps: tuple,
                 window: tuple | None) -> list[str]:
    """Problems in the five screenshots (decoded): a size that is not the
    screen's, a login window (`window`, x0, y0, x1, y1) that did not show
    the refusal (against the shot just before Log in was clicked) or give
    way to the desktop, a desktop with no taskbar, or apps that left the
    screen mostly desktop."""
    for image in (login, typed, refused, desktop, apps):
        if image[:2] != (WIDTH, HEIGHT):
            return [f"a screenshot is {image[0]}x{image[1]}, not {WIDTH}x{HEIGHT}"]
    if window is None:
        return [f"no UI:RECT for the window {LOGIN!r}"]
    problems = []
    # Only the message's band: the password field clears and the pointer
    # moves to the button between the two shots whatever the answer.
    band = message_band(window)
    share = changed(typed, refused, band)
    if share < MESSAGE_MIN:
        problems.append(f"the refusal changed {share:.1%} of the login window's message band,"
                        f" under {MESSAGE_MIN:.0%}")
    for what, box in (("the login window", window), ("the taskbar", TASKBAR)):
        share = changed(login, desktop, box)
        if share < CHANGED_MIN:
            problems.append(f"the desktop changed {share:.0%} of {what}, under {CHANGED_MIN:.0%}")
    common = most_common_share(apps)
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


def clicked_at(report: dict, until: str) -> int | None:
    """When the driver began the click that waited for `until` (ms from
    the page's opening)."""
    return next((step.get("at") for step in report.get("steps") or []
                 if (step.get("step") or {}).get("until") == until), None)


def timings(report: dict) -> dict:
    """The session's times (ms), as the driver saw the lines: the page's
    opening to the login screen, the right password's click to the
    accepted login and to the desktop, and each app's menu click to its
    `UP`."""
    marks = report.get("marks") or {}

    def span(start, end) -> int | str:
        return end - start if start is not None and end is not None else "n/a"

    login = clicked_at(report, "GREETER:LOGIN:PASS")
    return {
        "open_to_login_screen_ms": span(0, marks.get("GREETER:UP:PASS")),
        "login_click_to_accepted_ms": span(login, marks.get("GREETER:LOGIN:PASS")),
        "login_click_to_desktop_ms": span(login, marks.get("SHELL:UP:PASS")),
        "menu_click_to_up_ms": {
            channel: span(clicked_at(report, f"INIT:LAUNCH:PASS app={package}"),
                          marks.get(f"{channel}:UP:PASS"))
            for package, _, _, channel, _ in APPS
        },
    }


def summary(report: dict) -> dict:
    """The page's numbers, for the record: the browser, the session's
    times, draw cost and wake-to-canvas (median and worst, ms), input to
    the next draw, frames and rows."""
    page = report.get("page") or {}
    screen = page.get("screen") or {}

    def spread(samples: list) -> str:
        if not samples:
            return "n/a"
        ordered = sorted(samples)
        return f"median {ordered[len(ordered) // 2]:.2f} max {ordered[-1]:.2f} (n={len(ordered)})"

    return {
        "browser": report.get("browser", "unknown"),
        **timings(report),
        "frames": screen.get("frames", 0),
        "rows": screen.get("rows", 0),
        "draw_ms": spread(screen.get("drawMs", [])),
        "wake_to_canvas_ms": spread(screen.get("wakeMs", [])),
        "input_to_draw_ms": spread(page.get("inputToPixelMs", [])),
    }
