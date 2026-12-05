#!/usr/bin/env python3
"""Checks what a test PC got from the Android session test's gestures (SessionTest.gestures): its display's input as
xev recorded it (a window over the whole 1280 x 720 display, root coordinates), the gestures told apart by the middle
clicks the test makes between them. Usage: check_gestures.py xev.log (run_android_e2e.sh records it with
`xev -geometry 1280x720+0+0 -event mouse` started before the clock window, which stays on top of it). Prints one line
a gesture, then GESTURES_PASS or GESTURES_FAIL."""
import re
import sys

W, H = 1280, 720
# SessionTest.GESTURE_POINTS: tap, two-finger tap, long press, drag from, drag to, the tap in the zoomed picture, the
# mouse's left click, its right click, the hold in the zoomed picture, the zoomed drag from, to.
POINTS = [(0.60, 0.30), (0.70, 0.50), (0.75, 0.40), (0.55, 0.70), (0.85, 0.75), (0.55, 0.45), (0.45, 0.60),
          (0.65, 0.65), (0.45, 0.55), (0.42, 0.42), (0.58, 0.58)]
NAMES = [
    "tap: a left click there",
    "two-finger tap: a right click",
    "long press: a right click",
    "drag: left button down at its start, up at its end",
    "two fingers down: wheel up only",
    "two fingers up: wheel down only",
    "pinch out: no button",
    "tap in the zoomed picture: a left click where the finger is",
    "hold in the zoomed picture, lifted: a right click there",
    "hold in the zoomed picture, then a drag: left button down at its start, up at its end",
    "one finger moved in the zoomed picture (the picture moves): nothing at all",
    "pinch in: no button",
    "mouse mode, a finger moved right: the pointer right, no button",
    "mouse mode, tap then double tap held and moved: a click, then a drag right",
    "touch mode, the rail's tab dragged twice and tapped twice: nothing at all",
    "a mouse's clicks on the control center and on the scrim beside it: no button",
    "a mouse's left click on the picture: a left click there",
    "a mouse's right click on the picture: a right click there",
]
EVENT = re.compile(
    r"^(ButtonPress|ButtonRelease|MotionNotify) event,[^\n]*\n[^\n]*root:\((-?\d+),(-?\d+)\),\n\s*state 0x[0-9a-f]+, "
    r"(?:button (\d+)|is_hint)",
    re.M,
)


def point(n):
    return POINTS[n][0] * (W - 1), POINTS[n][1] * (H - 1)


def events(text):
    return [(kind, int(button or 0), int(x), int(y)) for kind, x, y, button in EVENT.findall(text)]


def segments(all_events):
    """The events between middle clicks (the first: before the first one)."""
    parts = [[]]
    for event in all_events:
        if event[1] == 2:
            if event[0] == "ButtonPress":
                parts.append([])
            continue
        parts[-1].append(event)
    return parts


def presses(seg, button=None):
    return [e for e in seg if e[0] == "ButtonPress" and (button is None or e[1] == button)]


def releases(seg, button=None):
    return [e for e in seg if e[0] == "ButtonRelease" and (button is None or e[1] == button)]


def motions(seg):
    return [e for e in seg if e[0] == "MotionNotify"]


def near(event, where, tolerance):
    return abs(event[2] - where[0]) <= tolerance and abs(event[3] - where[1]) <= tolerance


def at(event):
    return f"({event[2]},{event[3]})"


def one_click(seg, button, where, tolerance):
    p, r = presses(seg), releases(seg)
    if len(p) != 1 or len(r) != 1 or p[0][1] != button or r[0][1] != button:
        return False, f"buttons {[e[1] for e in p]} down, {[e[1] for e in r]} up"
    ok = near(p[0], where, tolerance) and near(r[0], where, tolerance)
    return ok, f"button {button} at {at(p[0])}, wanted ({where[0]:.0f},{where[1]:.0f}) +-{tolerance}"


def drag(seg, start, end):
    p, r = presses(seg), releases(seg)
    if len(p) != 1 or len(r) != 1 or p[0][1] != 1 or r[0][1] != 1:
        return False, f"buttons {[e[1] for e in p]} down, {[e[1] for e in r]} up"
    moved = [e for e in seg if e[0] == "MotionNotify" and seg.index(e) > seg.index(p[0])]
    ok = near(p[0], point(start), 8) and near(r[0], point(end), 10) and len(moved) >= 3
    return ok, f"down at {at(p[0])}, up at {at(r[0])}, {len(moved)} moves between"


def check(n, seg):
    if n == 0:
        return one_click(seg, 1, point(0), 6)
    if n == 1:
        return one_click(seg, 3, point(1), 6)
    if n == 2:
        return one_click(seg, 3, point(2), 6)
    if n == 3:
        return drag(seg, 3, 4)
    if n in (4, 5):
        want, other = (4, 5) if n == 4 else (5, 4)
        p = presses(seg)
        ok = len(p) >= 2 and all(e[1] == want for e in p)
        return ok, f"{len(presses(seg, want))} wheel steps of button {want}, {len(presses(seg, other))} of {other}, " \
                   f"other buttons {[e[1] for e in p if e[1] not in (4, 5)]}"
    if n in (6, 11):
        p = presses(seg)
        return not p, f"buttons {[e[1] for e in p]}"
    if n == 7:
        return one_click(seg, 1, point(5), 8)
    if n == 8:
        return one_click(seg, 3, point(8), 8)
    if n == 9:
        return drag(seg, 9, 10)
    if n in (10, 14):
        return not seg, f"{len(presses(seg))} buttons down, {len(releases(seg))} up, {len(motions(seg))} moves"
    if n == 12:
        p, m = presses(seg), motions(seg)
        if p or len(m) < 2:
            return False, f"buttons {[e[1] for e in p]}, {len(m)} moves"
        return m[-1][2] - m[0][2] >= 40, f"{len(m)} moves, from {at(m[0])} to {at(m[-1])}"
    if n == 13:
        p, r = presses(seg), releases(seg)
        if [e[1] for e in p] != [1, 1] or [e[1] for e in r] != [1, 1]:
            return False, f"buttons {[e[1] for e in p]} down, {[e[1] for e in r]} up"
        click_ok = near(r[0], (p[0][2], p[0][3]), 2)
        moved = [e for e in motions(seg) if seg.index(e) > seg.index(p[1])]
        drag_ok = r[1][2] > p[1][2] + 20 and len(moved) >= 2
        return click_ok and drag_ok, f"click at {at(p[0])}; down at {at(p[1])}, {len(moved)} moves, up at {at(r[1])}"
    if n == 15:
        # The pointer may move (a mouse over the picture moves it once the control center is gone), no button.
        p, r = presses(seg), releases(seg)
        return not p and not r, f"buttons {[e[1] for e in p]} down, {[e[1] for e in r]} up"
    if n == 16:
        return one_click(seg, 1, point(6), 8)
    if n == 17:
        return one_click(seg, 3, point(7), 8)
    return False, "?"


def main():
    text = open(sys.argv[1], encoding="utf-8", errors="replace").read()
    parts = segments(events(text))
    gestures = parts[1:1 + len(NAMES)]
    print(f"{len(events(text))} events, {len(parts) - 1} middle clicks")
    passed = len(gestures) == len(NAMES)
    for n, name in enumerate(NAMES):
        if n >= len(gestures):
            print(f"GESTURE {n + 1} {name}: FAIL not recorded")
            continue
        ok, detail = check(n, gestures[n])
        passed &= ok
        print(f"GESTURE {n + 1} {name}: {'PASS' if ok else 'FAIL'} {detail}")
    print("GESTURES_PASS" if passed else "GESTURES_FAIL")


if __name__ == "__main__":
    main()
