"""Exercise decoder fallback in one Windows viewer/agent session per case.

Build both binaries with their test-switches features. The basic cases need
HEVC encode/decode and hardware H.264 decode. Add --av1 on a machine with
hardware AV1 encode/decode to cover both optional codecs.
"""
import argparse
from contextlib import ExitStack
from pathlib import Path
import re
import socket
import subprocess
import tempfile
import time


def run(bin_dir, reports, name, preference, switches, failed, last, software=False):
    folder = reports / name
    folder.mkdir()
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        address = f"127.0.0.1:{sock.getsockname()[1]}"

    def start(stack, program, args):
        process = subprocess.Popen([bin_dir / program, *args], cwd=folder)

        def stop():
            if process.poll() is None:
                process.kill()
            process.wait()

        stack.callback(stop)
        return process

    with ExitStack() as stack:
        viewer = start(stack, "queqiao-viewer.exe", [
            "--listen", address, "--seconds", "9", "--report", "viewer.txt",
            "--width", "600", "--mute", "--chroma420", "--codec", preference,
            "--force", switches,
        ])
        time.sleep(0.6)
        agent = start(stack, "queqiao-agent.exe", [
            "--connect", address, "--seconds", "14", "--report", "agent.txt",
        ])
        for process in (viewer, agent):
            if process.wait(timeout=40) != 0:
                raise RuntimeError(f"{name}: process exited {process.returncode}, see {folder}")

    log = (folder / "viewer.txt").read_text(encoding="utf-8-sig")
    failures = re.findall(r"^(H\.265|AV1) decoder refused the stream", log, re.M)
    resumed = re.findall(r"^video resumed in (\S+)", log, re.M)
    totals = re.search(r"(\d+) decoded, (\d+) shown", log)
    formats = re.search(r"frames by codec: H\.264 (\d+), AV1 (\d+), H\.265 (\d+)", log)
    if not totals or not formats:
        raise RuntimeError(f"{name}: missing frame counts, see {folder}")
    counts = dict(zip(("H.264", "AV1", "H.265"), map(int, formats.groups())))
    if (failures != failed or resumed != ([last] if failed else [])
            or counts[last] < 2 or int(totals[2]) < 2 or "ended: time is up" not in log
            or ("H.264 decoder failed" in log) != software
            or (software and "using OpenH264" not in log)
            or ("delta_once" in switches and "injected one inter-frame decode failure" not in log)
            or ("decode_av1:off" in switches and counts["AV1"] != 0)):
        raise RuntimeError(f"{name}: unexpected recovery or playback, see {folder}")
    print(f"{name}: {', '.join([*failed, last])}; {totals[2]} shown", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--av1", action="store_true")
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    reports = Path(tempfile.mkdtemp(prefix="decode-fallback-", dir=args.out)).resolve()
    print(f"Reports: {reports}", flush=True)
    cases = [
        ("healthy_hevc", "h265", "", [], "H.265", False),
        ("damaged_delta", "h265", "decode_fail:delta_once", [], "H.265", False),
        ("hevc_without_av1", "auto", "decode_av1:off,decode_fail:h265", ["H.265"], "H.264", False),
        ("h264_software", "h264", "decode_fail:h264", [], "H.264", True),
    ]
    if args.av1:
        cases.extend([
            ("hevc_to_av1", "h265", "decode_fail:h265", ["H.265"], "AV1", False),
            ("av1_to_hevc", "av1", "decode_fail:av1", ["AV1"], "H.265", False),
            ("both_refused", "h265", "decode_fail:h265+av1", ["H.265", "AV1"], "H.264", False),
        ])
    for case in cases:
        run(args.bin.resolve(), reports, *case)
