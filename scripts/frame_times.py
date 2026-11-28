#!/usr/bin/env python3
"""Tests: the delay end to end from the agent's and the viewer's --frame-times files of one session with both programs
on one machine (they share its clock). The viewer's own "screen change -> shown" adds half a round trip to what each
side measured, so it leaves out the time a frame waits in the sender's queue and on a narrow link; this measures it
(2026-11-28).

Usage: frame_times.py <agent file> <viewer file> [seconds of the start, 5 by default]
Prints, for the start and for the rest of the session: frames shown a second, the delay from a screen change to its
picture shown (median, 95th percentile, most), the picture's age sampled every 10 ms (how old what the viewer showed
was at any moment: a frozen or lagging picture grows old), and the longest time without a new picture.
"""
import sys


def quantiles(values):
    if not values:
        return "-"
    values = sorted(values)
    at = lambda q: values[min(len(values) - 1, int(q * (len(values) - 1) + 0.5))]
    return f"median {at(0.5):.0f} p95 {at(0.95):.0f} max {values[-1]:.0f}"


def main():
    agent_path, viewer_path = sys.argv[1], sys.argv[2]
    start_s = float(sys.argv[3]) if len(sys.argv) > 3 else 5.0
    # Agent: time stamp, picture changed (us), sent (us), bytes, keyframe, a screen change.
    sent = {}
    first_sent = None
    content = None
    for line in open(agent_path):
        parts = line.split()
        if len(parts) < 6:
            continue
        stamp, changed, at, size, key, screen = (int(p) for p in parts[:6])
        # A keyframe sent again (no screen change) shows the picture of the last change.
        if screen or content is None:
            content = changed
        sent.setdefault(stamp, []).append((at, content, screen, size, key))
        first_sent = at if first_sent is None else min(first_sent, at)
    shown = []
    for line in open(viewer_path):
        parts = line.split()
        if len(parts) < 2:
            continue
        stamp, at = int(parts[0]), int(parts[1])
        # The latest frame of that time stamp sent before it was shown (an encoder made anew counts from 0 again).
        match = [entry for entry in sent.get(stamp, []) if entry[0] <= at]
        if match:
            shown.append((at, match[-1]))
    if not shown or first_sent is None:
        print("frame times: nothing to join")
        return
    shown.sort()
    t0 = first_sent
    end = shown[-1][0]
    boundary = t0 + start_s * 1e6

    def part(name, low, high):
        frames = [(at, entry) for at, entry in shown if low <= at < high]
        seconds = max((min(high, end) - low) / 1e6, 1e-6)
        delays = [(at - entry[1]) / 1e3 for at, entry in frames if entry[2]]
        # The picture's age every 10 ms from the first picture shown in this part.
        ages, gap, last_at = [], 0.0, None
        index, current, tick = 0, None, low
        while tick < min(high, end):
            while index < len(shown) and shown[index][0] <= tick:
                current = shown[index][1][1]
                index += 1
            if current is not None:
                ages.append((tick - current) / 1e3)
            tick += 10_000
        for at, _ in frames:
            if last_at is not None:
                gap = max(gap, (at - last_at) / 1e3)
            last_at = at
        print(
            f"{name}: {len(frames) / seconds:.0f} frames shown a second; screen change -> shown, ms: {quantiles(delays)}; "
            f"picture age, ms: {quantiles(ages)}; longest without a new picture {gap:.0f} ms"
        )

    print(f"frame times: {sum(len(v) for v in sent.values())} frames sent, {len(shown)} shown; first shown "
          f"{(shown[0][0] - t0) / 1e3:.0f} ms after the first sent")
    part(f"first {start_s:.0f} s", t0, boundary)
    part("after", boundary, end + 1)
    # Frames shown in each second (from the first frame sent).
    course = []
    second = 0
    while t0 + second * 1e6 <= end and second < 60:
        low, high = t0 + second * 1e6, t0 + (second + 1) * 1e6
        course.append(str(sum(1 for at, _ in shown if low <= at < high)))
        second += 1
    print("frames shown, every second: " + " ".join(course))


main()
