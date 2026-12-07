#!/usr/bin/env bash
# A file sent over an emulated narrow link while the viewer's input and pings go the same way (2026-12-07): the
# sender may only be a few MB ahead of what arrived. A 12.41 GB file sent from one Windows PC to another through a
# relay of about 2 MB/s showed 100 % after 20 minutes, with "0 completed", and was cut off when the session ended:
# each control message (the person's input, the viewer's pings) let the sender read 4 MB more, because the files'
# QUIC queue was counted as empty then, so the sender read the whole file into memory far ahead of the link.
# The Linux viewer sends a file of MB megabytes to the Linux agent over 127.0.0.1, what the viewer sends through the
# test bottleneck (QUEQIAO_FORCE=shape, crates/queqiao-transport/src/shape.rs) at KBITS kbit/s, while the pointer
# moves over the viewer's window 30 times a second. Prints the course of the file data the viewer sent and the agent
# received, each second, and how far the sender was ahead at most (scripts/files_ahead.py); FILES_AHEAD_PASS when it
# never was more than AHEAD_MB ahead and the file arrived whole.
# Usage: scripts/run_files_narrow_linux.sh [KBITS (20000)] [MB (40)] [label (files)]
#   environment: CARGO_TARGET_DIR, SECONDS_RUN (40), AHEAD_MB (24), DISPLAY_BASE (87), BUILD=0 (as built)
# The reports stay in /tmp/qq_files_narrow_<label>.
set -u
cd "$(dirname "$0")/.." || exit 1
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$PWD/target}
kbits=${1:-20000}; mb=${2:-40}; label=${3:-files}
seconds=${SECONDS_RUN:-40}
if [ "${BUILD:-1}" != 0 ]; then
    nice -n 10 cargo build -q --release --features queqiao-agent/test-switches,queqiao-viewer/test-switches \
        -p queqiao-agent -p queqiao-viewer 2>&1 | tail -3
fi
bin=$CARGO_TARGET_DIR/release
out=/tmp/qq_files_narrow_$label; rm -rf "$out"; mkdir -p "$out/config" "$out/state" "$out/home" "$out/send"
mkdir -m 700 "$out/run"
# Both programs' folders (the agent's downloads too) inside $out.
export XDG_CONFIG_HOME=$out/config XDG_STATE_HOME=$out/state XDG_RUNTIME_DIR=$out/run HOME=$out/home
unset WAYLAND_DISPLAY
head -c $((mb * 1000 * 1000)) /dev/urandom > "$out/send/big.bin"
base=${DISPLAY_BASE:-87}
D=:$base; V=:$((base + 1))
Xvfb $D -screen 0 1280x720x24 -noreset > "$out/x1.log" 2>&1 & x1=$!
Xvfb $V -screen 0 1280x720x24 -noreset > "$out/x2.log" 2>&1 & x2=$!
sleep 1.5
port=$(( 48200 + RANDOM % 80 ))
DISPLAY=$V QUEQIAO_FORCE="shape:$kbits/300/0" $bin/queqiao-viewer --listen 127.0.0.1:$port --seconds "$seconds" \
    --report "$out/viewer.txt" --send-file "$out/send/big.bin" > "$out/viewer.out" 2>&1 & viewer=$!
sleep 1
# The person's input: the pointer over the viewer's window 30 times a second (each move a control message).
( sleep 4; for i in $(seq 1 $((seconds * 30))); do
      DISPLAY=$V xdotool mousemove $(( 200 + (i * 37) % 800 )) $(( 150 + (i * 23) % 400 )) 2> /dev/null; sleep 0.033
  done ) & mover=$!
DISPLAY=$D timeout $((seconds + 35)) $bin/queqiao-agent --connect 127.0.0.1:$port --seconds "$seconds" \
    --report "$out/agent.txt" > "$out/agent.out" 2>&1
wait $viewer
kill $mover $x1 $x2 2> /dev/null
echo "=== $label ($kbits kbit/s, $mb MB)"
grep -hE "^file data (sent|received)|files:|^input:" "$out/viewer.txt" "$out/agent.txt" | cut -c1-400
arrived=$(find "$out/home" -name big.bin -type f 2> /dev/null | head -1)
python3 scripts/files_ahead.py "$out/viewer.txt" "$out/agent.txt" "${AHEAD_MB:-24}" "$out/send/big.bin" "$arrived"
