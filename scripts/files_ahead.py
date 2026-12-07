#!/usr/bin/env python3
"""How far a file's sender got ahead of its receiver (scripts/run_files_narrow_linux.sh).

Reads "file data sent: MB each second: ..." from the sender's report and "file data received: ..." from the
receiver's, adds each up second by second, and prints the most the sender was ahead. The two courses start when each
side's first chunk went or came, a round trip apart at most, so a second's difference is within the threshold.
FILES_AHEAD_PASS when the sender was never more than AHEAD_MB ahead and the file arrived whole (same bytes), else
FILES_AHEAD_FAIL with why.

Usage: files_ahead.py SENDER_REPORT RECEIVER_REPORT AHEAD_MB SENT_FILE [ARRIVED_FILE]
"""
import filecmp
import os
import sys


def course(path, kind):
    """The MB of each second of the first "file data <kind>:" line, or None."""
    with open(path, encoding="utf-8", errors="replace") as report:
        for line in report:
            prefix = f"file data {kind}: MB each second: "
            if line.startswith(prefix):
                values = line[len(prefix):].split(";")[0].split()
                return [float(value) for value in values]
    return None


def main():
    if len(sys.argv) < 5:
        print(__doc__)
        return 2
    sender, receiver, most = sys.argv[1], sys.argv[2], float(sys.argv[3])
    sent_file = sys.argv[4]
    arrived_file = sys.argv[5] if len(sys.argv) > 5 else ""
    sent = course(sender, "sent")
    received = course(receiver, "received")
    failures = []
    if sent is None or received is None:
        failures.append(f"no course of the file data (sent: {sent is not None}, received: {received is not None})")
    else:
        total_sent = total_received = 0.0
        ahead = []
        for second in range(max(len(sent), len(received))):
            total_sent += sent[second] if second < len(sent) else 0.0
            total_received += received[second] if second < len(received) else 0.0
            ahead.append(total_sent - total_received)
        worst = max(ahead)
        print(f"sent in all {total_sent:.1f} MB over {len(sent)} s, received {total_received:.1f} MB over "
              f"{len(received)} s; the sender ahead at most {worst:.1f} MB (second {ahead.index(worst)})")
        print("ahead each second, MB: " + " ".join(f"{value:.0f}" for value in ahead))
        if worst > most:
            failures.append(f"the sender was {worst:.1f} MB ahead of the receiver (at most {most:.0f})")
    if not arrived_file or not os.path.isfile(arrived_file):
        failures.append("the file did not arrive")
    elif not filecmp.cmp(sent_file, arrived_file, shallow=False):
        failures.append("the file arrived changed")
    if failures:
        print("FILES_AHEAD_FAIL " + "; ".join(failures))
        return 1
    print("FILES_AHEAD_PASS")
    return 0


if __name__ == "__main__":
    sys.exit(main())
