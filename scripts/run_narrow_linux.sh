#!/usr/bin/env bash
# A session over an emulated narrow link (2026-11-28): the Linux agent and viewer over 127.0.0.1, what the agent sends
# through the test bottleneck (QUEQIAO_FORCE=shape, crates/queqiao-transport/src/shape.rs), while a large window of
# text is dragged across the agent's screen 30 times a second over a terminal that changes once a second. Prints the
# lines of both reports that tell how the picture went, and the delay end to end (scripts/frame_times.py). The agent's
# screen is Xvfb :$DISPLAY_BASE, the viewer's window Xvfb :$DISPLAY_BASE+1. Needs Xvfb, xterm, xdotool.
# Usage: scripts/run_narrow_linux.sh <kbit/s>/<queue ms>/<loss per mille>[/<delay ms>[/<after s>/<then kbit/s>]] <label>
#   environment: CARGO_TARGET_DIR, SECONDS_RUN (25), CODEC (the viewer's --codec, h264), BACK (a shape spec for what
#   the viewer sends, e.g. 100000/1000/0/40 for a round trip on the way back too), AGENT_FORCE (more of the agent's
#   QUEQIAO_FORCE, e.g. start:8000), AGENT_BIN / VIEWER_BIN (another build's program on one side: an older version
#   against this one), DISPLAY_BASE (85), BUILD=0 (as built), PAUSE=1 (the drag still every other 5 s), VIEWER_EXTRA (more of the viewer's options, e.g.
#   --chroma420), POINTER=1 (the pointer
#   between a terminal and the bare screen: its shapes).
# The reports stay in /tmp/qq_narrow_<label>.
set -u
cd "$(dirname "$0")/.." || exit 1
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$PWD/target}
seconds=${SECONDS_RUN:-25}
if [ "${BUILD:-1}" != 0 ]; then
    nice -n 10 cargo build -q --release --features queqiao-agent/test-switches,queqiao-viewer/test-switches \
        -p queqiao-agent -p queqiao-viewer 2>&1 | tail -3
fi
bin=$CARGO_TARGET_DIR/release
out=/tmp/qq_narrow_$2; rm -rf "$out"; mkdir -p "$out/config" "$out/state"; mkdir -m 700 "$out/run"
export XDG_CONFIG_HOME=$out/config XDG_STATE_HOME=$out/state XDG_RUNTIME_DIR=$out/run
unset WAYLAND_DISPLAY
base=${DISPLAY_BASE:-85}
D=:$base; V=:$((base + 1))
Xvfb $D -screen 0 1920x1080x24 -noreset > "$out/x1.log" 2>&1 & x1=$!
Xvfb $V -screen 0 1920x1080x24 -noreset > "$out/x2.log" 2>&1 & x2=$!
sleep 1.5
DISPLAY=$D xterm -geometry 160x50+0+0 -e "top -d 1" > /dev/null 2>&1 & t1=$!
# The dragged window: a large terminal full of varied text (as a document or a web page).
seq 1 4000 | awk '{ printf "%05d the quick brown fox %s jumps over the lazy dog %x\n", $1, $1 * 7919, $1 * 104729 }' > "$out/text.txt"
DISPLAY=$D xterm -name dragged -geometry 110x45+100+100 -fa Monospace -fs 10 -e "cat $out/text.txt; sleep 600" > /dev/null 2>&1 & t2=$!
( sleep 3; w=$(DISPLAY=$D xdotool search --classname dragged | head -1)
  for i in $(seq 1 $((seconds * 30))); do
      # PAUSE=1: still every other 5 s (the picture must come back at once after a still screen).
      if [ -n "${PAUSE:-}" ] && [ $(( (i / 150) % 2 )) = 1 ]; then sleep 0.033; continue; fi
      DISPLAY=$D xdotool windowmove "$w" $(( 50 + (i * 23) % 900 )) $(( 50 + (i * 11) % 300 )) 2> /dev/null; sleep 0.033
  done ) & mover=$!
# POINTER=1: the pointer goes back and forth between the terminal (its text cursor) and the bare screen (the X cursor)
# 3 times a second: the agent's pointer shapes (each shape once, then by its fingerprint to a viewer that keeps them).
if [ -n "${POINTER:-}" ]; then
    ( sleep 3; for i in $(seq 1 $((seconds * 3))); do
          DISPLAY=$D xdotool mousemove $(( i % 2 == 0 ? 60 : 1800 )) $(( i % 2 == 0 ? 60 : 1000 )) 2> /dev/null; sleep 0.33
      done ) & pointer=$!
fi
port=$(( 48100 + RANDOM % 80 ))
DISPLAY=$V QUEQIAO_FORCE=${BACK:+shape:$BACK} ${VIEWER_BIN:-$bin/queqiao-viewer} --listen 127.0.0.1:$port --seconds "$seconds" \
    --report "$out/viewer.txt" --frame-times "$out/viewer_frames.txt" --codec "${CODEC:-h264}" ${VIEWER_EXTRA:-} > "$out/viewer.out" 2>&1 & viewer=$!
sleep 1
DISPLAY=$D QUEQIAO_FORCE="shape:$1${AGENT_FORCE:+,$AGENT_FORCE}" timeout $((seconds + 35)) ${AGENT_BIN:-$bin/queqiao-agent} --connect 127.0.0.1:$port \
    --seconds "$seconds" --report "$out/agent.txt" --frame-times "$out/agent_frames.txt" > "$out/agent.out" 2>&1
wait $viewer
kill $mover ${pointer:-} $t1 $t2 $x1 $x2 2> /dev/null
echo "=== $2 ($1${BACK:+, back $BACK})"
grep -E "screen changes|bitrate course|keyframes|frame-rate fit|bitrate: started|narrow link|first picture|sharp pictures|command from the viewer: picture" "$out/agent.txt" | cut -c1-1200
grep -E "video out" "$out/agent.txt" | tail -1 | cut -c1-600
[ -n "${POINTER:-}" ] && grep -h "^pointer:" "$out/agent.txt" "$out/viewer.txt"
grep -E "^[0-9.]+ s: |first picture|arrival course|after a loss|before the first|screen change -> shown" "$out/viewer.txt" | cut -c1-600
python3 -I scripts/frame_times.py "$out/agent_frames.txt" "$out/viewer_frames.txt"
