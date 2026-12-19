#!/usr/bin/env python3
"""Self-test of the page boot's judge (`browser_judge.py`): a good run
passes, and each way a run can look good without being so fails."""

from __future__ import annotations

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from browser_judge import (  # noqa: E402
    ACCEPTED, APPS, COMPARES, HEIGHT, REFUSED, REQUIRED, SCRIPT, SECRET, TASKBAR, USER, WIDTH,
    WRONG, app_memory, has,
    judge_log, judge_pixels, judge_report, stop_lines, summary, timings,
)

GOOD_COMPARES = [f"WASM:PAGE:COMPARE:{name}:differ=0" for name in COMPARES]
# The login window as `xuid` printed it, and the name field's click in it
# (its centre, 260x195, plus the offset 27,-63).
WINDOW_LINE = "UI:RECT x=50 y=70 w=420 h=250 name=window:Log in"
WINDOW = (50, 70, 470, 320)
PRESS = "INPUTD:POINTER x=287 y=132 buttons=0x1 wheel=0,0"
RELEASE = "INPUTD:POINTER x=287 y=132 buttons=0x0 wheel=0,0"
# The keys typed into the login screen, as `inputd` traces them there.
TYPED = ["INPUTD:KEY secret down t=240 seq=10", "INPUTD:TEXT secret",
         "INPUTD:KEY secret up t=240 seq=11"] * len(USER + WRONG + SECRET)


def log(*extra: str, drop: str | None = None) -> str:
    """A good console: the window, the click, then every required line in
    order (refused before accepted, as `REQUIRED` lists them)."""
    lines = [line for line in REQUIRED if line != drop]
    click = [line for line in (PRESS, RELEASE) if drop is None or drop not in line]
    return "\n".join(["LazyOS: kernel entered", WINDOW_LINE, *click, *TYPED, *lines,
                      *GOOD_COMPARES, *extra])


def report(**page) -> dict:
    base = {
        "screen": {"frames": 30, "rows": 8000, "drawMs": [0.4, 0.5], "wakeMs": [12.0, 14.0]},
        "input": {"keys": 4, "packets": 3, "sent": 12, "dropped": 0},
        "inputToPixelMs": [13.0],
    }
    base.update(page)
    return {"ok": True, "isolated": True, "browser": "firefox 163.0", "page": base}


def image(fill: tuple, boxes: tuple = (), size=(WIDTH, HEIGHT)) -> tuple:
    """A decoded RGB image of `fill`, each (box, colour) of `boxes`
    painted."""
    width, height = size
    pixels = bytearray(bytes(fill) * (width * height))
    for (x0, y0, x1, y1), colour in boxes:
        for y in range(y0, y1):
            for x in range(x0, x1):
                at = (y * width + x) * 3
                pixels[at:at + 3] = bytes(colour)
    return width, height, 3, bytes(pixels)


class LogTest(unittest.TestCase):
    def test_a_good_log_passes(self):
        self.assertEqual(judge_log(log()), [])

    def test_a_password_character_on_serial_fails(self):
        for char in sorted(set(WRONG + SECRET)):
            for line in (f"INPUTD:TEXT u+{ord(char):x}",
                         f"INPUTD:KEY code=0x26 sym={ord(char):#x} mods=0x40 down t=9 seq=3"):
                with self.subTest(line=line):
                    problems = judge_log(log(line))
                    self.assertTrue(any("password" in p for p in problems), problems)

    def test_other_characters_on_serial_pass(self):
        # A key typed elsewhere ('q' is in neither password) is no secret.
        self.assertEqual(judge_log(log("INPUTD:TEXT u+71",
                                       "INPUTD:KEY code=0x10 sym=0x71 mods=0x40 down t=9 seq=3")),
                         [])

    def test_keys_the_trace_did_not_see_fail(self):
        text = log().replace("INPUTD:TEXT secret\n", "", 2)
        problems = judge_log(text)
        self.assertTrue(any("redacted" in p for p in problems), problems)

    def test_each_required_line_is_needed(self):
        for line in REQUIRED:
            with self.subTest(line=line):
                problems = judge_log(log(drop=line))
                self.assertTrue(any(line in problem for problem in problems), problems)

    def test_fatal_lines_fail(self):
        for line in [
            "LazyOS PANIC: oops",
            "wasm: trap: unreachable",
            "PROC:WASM:FAIL:task=3 program trapped",
            "WASM:PAGE:FAIL:not cross-origin isolated",
            "WASM:PAGE:EXCEPTION:Uncaught TypeError",
            "WASM:BROWSER:FAIL:Error: no line",
            "WASM:BROWSER:TIMEOUT:300",
            "WEB:INPUT:DROP losses=1 total=1",
            "[  12.5] WEB:INPUT:DROP losses=3 total=4",
            "LABEL:DENY label=app:os.lazy.docs iface=os.lazy.mimed",
            "INIT:LAUNCH:PREOPENS:FAIL app=os.lazy.docs too many preopens",
            "INIT:LAUNCH:PREOPEN:MISSING app=os.lazy.docs n=1",
            # The child could not open a preopen init named for it.
            "PROC:WASI:FAIL:task=12 preopen not opened errno=44 path=/docs",
            "PKGD:PROVISION:DONE installed=4 upgraded=0 kept=0 failed=1 free=1",
            "LOGIN:DENIED:PASS user=user reason=spawn-failed",
            "LOGIN:GRAPHICAL:FAIL session=1 reason=init-2",
            "LOGIN:AUTOLOGIN:PASS user=user",
            "GREETER:BUILD:FAIL no font",
            "SHELL:LAUNCH:FAIL app=os.lazy.calc err=2",
            "SHELL:UP:FAIL screen=0x0",
            "SHELL:FAILURE app=os.lazy.paint status=1",
            "SHELL:FAILURE app=os.lazy.calc status=139",
        ]:
            with self.subTest(line=line):
                self.assertTrue(any("fatal" in p for p in judge_log(log(line))))

    def test_the_shells_ordinary_lines_are_not_fatal(self):
        self.assertEqual(judge_log(log("SHELL:FAILURES:SUBSCRIBED", "GREETER:LOGIN:FAIL user=x",
                                       "SHELL:FAILURE app=timed status=1")), [])

    def test_a_value_is_matched_whole(self):
        # A pressed button 0x10 is not the left button, 0x1.
        text = log().replace("buttons=0x1", "buttons=0x10")
        self.assertIn(f"missing line: {PRESS.removesuffix(' wheel=0,0')}", judge_log(text))
        self.assertTrue(has("x buttons=0x1 wheel=0", "buttons=0x1"))
        self.assertTrue(has("x buttons=0x1", "buttons=0x1"))
        self.assertFalse(has("x buttons=0x10", "buttons=0x1"))

    def test_a_run_with_no_report_keeps_why_the_driver_stopped(self):
        told = "WASM:BROWSER:VERSION:x\nWASM:BROWSER:TIMEOUT:600\nWASM:BROWSER:FAIL:Error: no line\n"
        self.assertEqual(
            stop_lines(told), ["WASM:BROWSER:TIMEOUT:600", "WASM:BROWSER:FAIL:Error: no line"]
        )

    def test_a_canvas_apart_from_the_framebuffer_fails(self):
        text = log().replace("COMPARE:refused:differ=0", "COMPARE:refused:differ=17")
        self.assertTrue(any("17 pixels" in p for p in judge_log(text)))

    def test_a_missing_comparison_fails(self):
        text = log().replace("WASM:PAGE:COMPARE:desktop:differ=0", "")
        self.assertTrue(any("no comparison" in p for p in judge_log(text)))

    def test_a_trap_mid_line_fails(self):
        self.assertTrue(any("fatal" in p for p in judge_log(log("INIT:spawn part wasm: trap: unreachable"))))

    def test_a_machine_that_ended_fails(self):
        self.assertTrue(any("fatal" in p for p in judge_log(log("WASM:PAGE:END:trap:boom"))))

    def test_a_press_never_released_fails(self):
        problems = judge_log(log(drop=RELEASE))
        self.assertTrue(any("never released" in p for p in problems), problems)

    def test_a_pointer_elsewhere_fails(self):
        text = log().replace("x=287 y=132 buttons=0x1", "x=288 y=132 buttons=0x1")
        self.assertTrue(any("x=287 y=132" in p for p in judge_log(text)))

    def test_a_login_window_never_printed_fails(self):
        problems = judge_log(log().replace(WINDOW_LINE, ""))
        self.assertTrue(any("no UI:RECT" in p for p in problems), problems)

    def test_the_right_password_before_the_refusal_fails(self):
        lines = [line for line in log().splitlines() if line not in REFUSED]
        at = lines.index(ACCEPTED[-1]) + 1
        problems = judge_log("\n".join(lines[:at] + REFUSED + lines[at:]))
        self.assertTrue(any("before the wrong password" in p for p in problems), problems)


class ReportTest(unittest.TestCase):
    def test_a_good_report_passes(self):
        self.assertEqual(judge_report(report()), [])

    def test_a_failed_driver_fails(self):
        self.assertTrue(judge_report({"ok": False, "error": "boom"}))

    def test_a_page_not_cross_origin_isolated_fails(self):
        for isolated in (False, None):
            run = report()
            run["isolated"] = isolated
            self.assertEqual(judge_report(run), ["the page was not cross-origin isolated"])
        run = report()
        del run["isolated"]
        self.assertTrue(judge_report(run))

    def test_a_page_that_never_redrew_fails(self):
        self.assertTrue(judge_report(report(screen={"frames": 1})))
        self.assertTrue(judge_report(report(screen=None)))
        # Frames, but no row past the first full copy.
        self.assertTrue(judge_report(report(screen={"frames": 30, "rows": 768})))

    def test_a_machine_that_ended_fails_the_report(self):
        self.assertTrue(judge_report(report(outcome={"op": "trap", "error": "x"})))

    def test_dropped_or_absent_input_fails(self):
        self.assertTrue(judge_report(report(input={"sent": 12, "dropped": 3})))
        self.assertTrue(judge_report(report(input={"sent": 0, "dropped": 0})))
        self.assertTrue(judge_report(report(input=None)))

    def test_the_summary_reads_the_numbers(self):
        numbers = summary(report())
        self.assertEqual(numbers["frames"], 30)
        self.assertEqual(numbers["browser"], "firefox 163.0")
        self.assertIn("median", numbers["draw_ms"])
        self.assertEqual(summary({"page": {}})["input_to_draw_ms"], "n/a")

    def test_the_summary_reads_the_session_times_and_memory(self):
        run = report()
        run["marks"] = {"GREETER:UP:PASS": 1176, "GREETER:LOGIN:PASS": 6690,
                        "SHELL:UP:PASS": 6808, "CALC:UP:PASS": 9500}
        run["steps"] = [
            {"step": {"click_at": {}, "until": "GREETER:LOGIN:PASS"}, "at": 6635, "ms": 113},
            {"step": {"click_at": {}, "until": "INIT:LAUNCH:PASS app=os.lazy.calc"}, "at": 9000},
        ]
        times = timings(run)
        self.assertEqual(times["open_to_login_screen_ms"], 1176)
        self.assertEqual(times["login_click_to_accepted_ms"], 55)
        self.assertEqual(times["login_click_to_desktop_ms"], 173)
        self.assertEqual(times["menu_click_to_up_ms"]["CALC"], 500)
        self.assertEqual(times["menu_click_to_up_ms"]["DOCS"], "n/a")
        self.assertEqual(timings({})["login_click_to_desktop_ms"], "n/a")
        lines = ("[  3.1] CALC:WASM:MEM pages=160 bytes=10485760\n"
                 "DOCS:WASM:MEM pages=274 bytes=17956864\n"
                 "CALC:WASM:MEM pages=1 bytes=65536\n")
        self.assertEqual(app_memory(f"x\n{lines}"),
                         {"CALC": "10.0 MiB (160 pages)", "DOCS": "17.1 MiB (274 pages)"})
        self.assertEqual(app_memory("CALC:UP:PASS"), {})

    def test_required_lines_match_whole_words(self):
        package, _, _, _, preopens = APPS[0]
        wanted = f"INIT:LAUNCH:PREOPENS app={package} n={preopens}"
        for wrong in (f"{wanted}0", wanted.replace(package, package + "x")):
            text = log(drop=wanted) + "\n" + wrong
            problems = judge_log(text)
            self.assertTrue(any(wanted in p for p in problems), (wrong, problems))
        launched = f"INIT:LAUNCH:PASS app={package}"
        text = log(drop=launched) + f"\n{launched}.extra pid=4 session=0"
        self.assertTrue(any(launched in p for p in judge_log(text)))
        # A timestamp in front, or more after a space, still counts.
        text = log(drop=wanted) + f"\n[  3.1] {wanted} extra"
        self.assertEqual(judge_log(text), [])

    def test_every_core_package_is_required_and_launched_from_the_menu(self):
        clicked = {str((step.get("click_at") or {}).get("menu")) for step in SCRIPT}
        for package, category, row, channel, preopens in APPS:
            self.assertIn(f"INIT:LAUNCH:PREOPENS app={package} n={preopens}", REQUIRED)
            self.assertIn(f"INIT:LAUNCH:PASS app={package}", REQUIRED)
            self.assertIn(f"{channel}:UP:PASS", REQUIRED)
            self.assertTrue({category, row} <= clicked, (category, row))


BACK = (20, 20, 40)
PANEL = (60, 60, 90)
DRAWN = (220, 220, 220)
# The apps' windows, drawn by the last shot: half the screen.
APPS_BOX = (0, HEIGHT // 2, WIDTH, HEIGHT)
# The refusal's message, a strip of the login window.
MESSAGE = (60, 240, 300, 260)
# The name and password fields, and the Log in button with the pointer.
FIELDS = (160, 120, 400, 180)
BUTTON = (160, 190, 260, 225)


class PixelTest(unittest.TestCase):
    def shots(self, refused=DRAWN, desktop_window=BACK, taskbar=PANEL, apps=DRAWN):
        login = image(BACK, ((WINDOW, PANEL),))
        # The name and the password typed: the fields changed, as in the
        # refusal's shot, so only the message tells the two apart.
        typed = image(BACK, ((WINDOW, PANEL), (FIELDS, DRAWN)))
        refusal = image(BACK, ((WINDOW, PANEL), (FIELDS, DRAWN), (MESSAGE, refused)))
        desktop = image(BACK, ((WINDOW, desktop_window), (TASKBAR, taskbar)))
        shown = image(BACK, ((APPS_BOX, apps), (TASKBAR, taskbar)))
        return login, typed, refusal, desktop, shown

    def test_a_login_that_gave_way_to_the_desktop_passes(self):
        self.assertEqual(judge_pixels(*self.shots(), WINDOW), [])

    def test_a_refusal_that_drew_nothing_fails(self):
        problems = judge_pixels(*self.shots(refused=PANEL), WINDOW)
        self.assertTrue(any("refusal" in p for p in problems), problems)

    def test_a_cleared_field_and_a_moved_pointer_are_no_refusal(self):
        login, typed, _, desktop, shown = self.shots()
        # The field cleared and the pointer over the button, no message.
        moved = image(BACK, ((WINDOW, PANEL), (FIELDS, PANEL), (BUTTON, DRAWN)))
        problems = judge_pixels(login, typed, moved, desktop, shown, WINDOW)
        self.assertTrue(any("refusal" in p for p in problems), problems)

    def test_a_login_window_left_on_the_desktop_fails(self):
        problems = judge_pixels(*self.shots(desktop_window=PANEL), WINDOW)
        self.assertTrue(any("login window" in p for p in problems), problems)

    def test_a_desktop_with_no_taskbar_fails(self):
        problems = judge_pixels(*self.shots(taskbar=BACK), WINDOW)
        self.assertTrue(any("taskbar" in p for p in problems), problems)

    def test_apps_that_drew_nothing_fail(self):
        problems = judge_pixels(*self.shots(apps=BACK), WINDOW)
        self.assertTrue(any("one colour fills" in p for p in problems), problems)

    def test_no_login_window_fails(self):
        self.assertTrue(judge_pixels(*self.shots(), None))

    def test_a_screenshot_of_another_size_fails(self):
        small = image((0, 0, 0), size=(800, 800))
        self.assertTrue(judge_pixels(small, small, small, small, small, WINDOW))


if __name__ == "__main__":
    unittest.main()
