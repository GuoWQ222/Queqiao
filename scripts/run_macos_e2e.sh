#!/usr/bin/env bash
# The macOS agent end to end on a Mac (docs/MACOS.md; .github/workflows/macos.yml runs it on GitHub's macOS runners):
# a queqiao-server of its own on 127.0.0.1, the macOS agent logged in to it capturing this Mac's screen, and the mobile
# core's viewer probe (examples/core_probe, as scripts/run_mobile_core_probe.sh runs it against the Linux agent):
# pictures arrive (and one is decoded into received.png where ffmpeg is), input is applied (a click and typing land in
# scripts/macos_test_window.swift's window, the agent counts the events), files go both ways, the sound packets are
# counted. Then, where the macOS viewer builds, the viewer against the agent by address (as scripts/run_m2_linux.sh):
# the input test, the clipboard both ways, a picture of the viewer's session window.
#
# Permissions (TCC): GitHub's macOS images grant Screen Recording and Accessibility to the runner's own agent
# (/opt/hca/hosted-compute-agent) in the system's TCC database, and macOS asks the responsible process: the runner's
# agent for everything a job starts from its shell, so the agent started here has both. The image keeps System Integrity
# Protection off and the system database writable: this script also grants them to the agent's and the viewer's own
# paths (as the image grants its tools), for a run where the responsible process is the program itself.
#
# LOCK_TEST=1 (a Mac someone unlocks afterwards; never on CI): the probe also locks the Mac after its pause, types three
# letters at the lock screen and takes them back (QQ_PROBE_LOCK in core_probe), 36 s by default; the frames each step
# came at are printed (look at those pictures in received.h264), the viewer's part is skipped, the Mac stays locked.
# Output in $OUT (default /tmp/queqiao_macos_e2e). Prints MACOS_E2E_PASS, or MACOS_E2E_FAIL <why>, last; the viewer's
# part before it (MACOS_VIEWER_PASS, MACOS_VIEWER_FAIL <why> or MACOS_VIEWER_SKIP <why>), which does not decide.
set -u
cd "$(dirname "$0")/.." || exit 1
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$PWD/target}
out=${OUT:-/tmp/queqiao_macos_e2e}
rm -rf "$out"; mkdir -p "$out"
pids=()
finish() {
    [ ${#pids[@]} -gt 0 ] && kill "${pids[@]}" 2> /dev/null
    echo "$1"
    exit 0
}
# A home of its own: the agent's and the probe's settings, logins and keys, and the agent's Downloads, never the
# runner's.
home=$out/home
mkdir -p "$home"

echo "--- build"
features=queqiao-agent/test-switches
{ cargo build -q --release --features "$features" -p queqiao-server -p queqiao-agent \
    && cargo build -q --release -p queqiao-mobile --example core_probe; } > "$out/build.log" 2>&1 \
    || { grep -E "^error" -A6 "$out/build.log" | head -40; finish "MACOS_E2E_FAIL build"; }
viewer_built=0
cargo build -q --release --features queqiao-viewer/test-switches -p queqiao-viewer \
    > "$out/build_viewer.log" 2>&1 && viewer_built=1
bin=$CARGO_TARGET_DIR/release
agent=$bin/queqiao-agent

echo "--- this Mac"
sw_vers | tr '\n' ' '; echo
csrutil status 2> /dev/null || true
system_profiler SPDisplaysDataType 2> /dev/null | grep -E "Resolution|Display Type|Main Display" | head -6

echo "--- permissions"
# The system's TCC database (the image's own way, configure-tccdb-macos.sh): the agent's and the viewer's paths.
# Only on GitHub's runners (throwaway machines): never on a person's own Mac, where its permissions are theirs to give.
now=$(date +%s)
tcc="/Library/Application Support/com.apple.TCC/TCC.db"
[ "${GITHUB_ACTIONS:-}" = true ] || echo "TCC: not a GitHub runner, the system's permissions are left as they are"
[ "${GITHUB_ACTIONS:-}" = true ] && for program in "$agent" "$bin/queqiao-viewer"; do
    for service in kTCCServiceScreenCapture kTCCServiceAccessibility kTCCServicePostEvent kTCCServiceListenEvent; do
        sudo sqlite3 "$tcc" "INSERT OR REPLACE INTO access VALUES('$service','$program',1,2,4,1,NULL,NULL,0,'UNUSED',NULL,0,$now,NULL,NULL,'UNUSED',$now);" \
            2>> "$out/tcc.log" || echo "TCC: $service for $(basename "$program") not written (see tcc.log)"
    done
done
# The permission daemons read the database again when they start.
[ "${GITHUB_ACTIONS:-}" = true ] && { sudo killall tccd 2> /dev/null || true; }
sleep 1
# What the agent itself is allowed now (its own check, as a viewer's session asks it).
probe=$("$agent" --permission-probe 2>&1)
echo "agent's own check: $probe"
echo "$probe" > "$out/permissions.txt"

echo "--- the test window"
swiftc -O -o "$out/test_window" scripts/macos_test_window.swift > "$out/swiftc.log" 2>&1 \
    || { tail -5 "$out/swiftc.log"; finish "MACOS_E2E_FAIL the test window did not build"; }
"$out/test_window" "$out/window.log" > /dev/null 2>&1 &
pids+=($!)
for _ in $(seq 50); do grep -q '^ready' "$out/window.log" 2> /dev/null && break; sleep 0.2; done
grep -q '^ready' "$out/window.log" || finish "MACOS_E2E_FAIL the test window did not open"

echo "--- server"
data=$out/server
init=$("$bin/queqiao-server" init --data "$data" 2>&1)
pin=$(printf '%s\n' "$init" | grep -o 'fingerprint: [0-9a-f]\{64\}' | head -1 | cut -d' ' -f2)
[ -n "$pin" ] || finish "MACOS_E2E_FAIL server init"
password=$(head -c 16 /dev/urandom | od -An -tx1 | tr -d ' \n')
printf '%s\n' "$password" | "$bin/queqiao-server" add-user tester --data "$data" > /dev/null 2>&1
port=$(( 47600 + RANDOM % 300 ))
"$bin/queqiao-server" serve --listen "127.0.0.1:$port" --data "$data" --public-ip 127.0.0.1 --turn-port 0 \
    > "$out/server.txt" 2>&1 &
pids+=($!)
for _ in $(seq 50); do nc -z 127.0.0.1 "$port" 2> /dev/null && break; sleep 0.2; done

echo "--- agent and probe"
device=$(scutil --get ComputerName 2> /dev/null)
mkdir -p "$out/pc_share" "$out/probe_received" "$out/probe"
head -c 3000000 /dev/urandom > "$out/phone_upload.bin"
head -c 2000000 /dev/urandom > "$out/pc_share/report.bin"
HOME=$home "$agent" --server "127.0.0.1:$port" --pin "$pin" --user tester --password "$password" \
    --sessions 1 --seconds 45 --report "$out/agent_report.txt" > "$out/agent.txt" 2>&1 &
agent_pid=$!
pids+=($agent_pid)
sleep 4
QQ_PROBE_SEND=$out/phone_upload.bin QQ_PROBE_FETCH=$out/pc_share/report.bin QQ_PROBE_RECEIVED=$out/probe_received \
    QQ_PROBE_VIDEO=$out/received.h264 QQ_PROBE_TOUCH=1 QQ_PROBE_LOCK=${LOCK_TEST:-} HOME=$home \
    "$bin/examples/core_probe" "$out/probe" "127.0.0.1:$port" "$pin" tester "$password" "$device" \
    "${SECONDS_RUN:-$([ "${LOCK_TEST:-}" = 1 ] && echo 36 || echo 16)}" \
    > "$out/probe.txt" 2>&1
# The agent ends after its one session, or after its 45 s without one: its report says why either way.
for _ in $(seq 100); do [ -s "$out/agent_report.txt" ] && break; sleep 0.5; done
screencapture -x "$out/this_mac_screen.png" 2> /dev/null || true
grep -v '^event: ' "$out/probe.txt" | tail -5
head -40 "$out/agent_report.txt" 2> /dev/null
echo "--- the test window's log"
head -60 "$out/window.log"

# A received picture as an image (the first one ffmpeg can decode: it waits for the keyframe).
if command -v ffmpeg > /dev/null 2>&1 && [ -s "$out/received.h264" ]; then
    for format in h264 hevc; do
        ffmpeg -loglevel error -y -f "$format" -i "$out/received.h264" -frames:v 1 "$out/received.png" 2>> "$out/ffmpeg.log" \
            && [ -s "$out/received.png" ] && break
    done
fi
[ -s "$out/received.png" ] && echo "received picture: received.png" || echo "received picture: not decoded (ffmpeg missing or no keyframe)"

why=''
grep -q CORE_PROBE_PASS "$out/probe.txt" || why="$why probe"
grep -q "RESULT PASS" "$out/agent_report.txt" 2> /dev/null || why="$why agent"
# Input: the probe's seven events reached the agent and none was refused; the click and the typing reached the window.
inputs=$(grep -o 'input: [0-9]* events' "$out/agent_report.txt" 2> /dev/null | head -1 | cut -d' ' -f2)
[ "${inputs:-0}" -ge 7 ] || why="$why input-count(${inputs:-none})"
grep -q "input: [0-9]* events, 0 refused" "$out/agent_report.txt" 2> /dev/null || why="$why input-refused"
grep -q '^click ' "$out/window.log" || why="$why click"
# "typed", then Chinese (zhong wen) and e-acute in UTF-8 (the script stays ASCII).
expected=$(printf 'typed \344\270\255\346\226\207 \303\251')
grep -qF "$expected" "$out/window.log" || why="$why typing"
# Files both ways.
cmp -s "$out/phone_upload.bin" "$home/Downloads/Queqiao/phone_upload.bin" || why="$why file-to-mac"
cmp -s "$out/pc_share/report.bin" "$out/probe_received/report.bin" || why="$why file-from-mac"
# Touch (a phone's "Screen touch" as a trackpad, touch_mac.rs): the probe's two-finger scroll, pinch and turn reach the
# test window as a continuous scroll with phases, a magnification and a rotation. Reported, not deciding yet.
if grep -q "touch taken" "$out/agent_report.txt" 2> /dev/null; then
    touch_why=''
    grep -q '^wheel .* precise true phase [1-9]' "$out/window.log" || touch_why="$touch_why scroll"
    grep -q '^magnify [0-9]' "$out/window.log" || touch_why="$touch_why magnify"
    grep -q '^rotate [0-9]' "$out/window.log" || touch_why="$touch_why rotate"
    [ -z "$touch_why" ] && echo "MACOS_TOUCH_PASS" || echo "MACOS_TOUCH_FAIL$touch_why"
else
    echo "MACOS_TOUCH_SKIP the agent does not say it takes touch"
fi
# The lock screen (LOCK_TEST): what the probe did there and what the agent said; the pictures are to be looked at.
if [ "${LOCK_TEST:-}" = 1 ]; then
    grep -E '^probe: (lock|at the lock screen)' "$out/probe.txt"
    grep -i -E 'lock|capture' "$out/agent_report.txt" 2> /dev/null | head -20
    echo "MACOS_LOCK_DONE (the Mac stays locked; pictures in received.h264)"
fi
# Sound: counted, not required (a runner has no sound device of its own).
grep -o '[0-9]* sound packets' "$out/probe.txt" | head -1 | sed 's/^/sound: /'
kill "$agent_pid" 2> /dev/null

echo "--- viewer by address"
if [ "${LOCK_TEST:-}" = 1 ]; then
    echo "MACOS_VIEWER_SKIP the Mac is locked (LOCK_TEST)"
elif [ "$viewer_built" = 1 ]; then
    vport=$(( 48000 + RANDOM % 300 ))
    HOME=$home "$bin/queqiao-viewer" --listen "127.0.0.1:$vport" --seconds 20 --report "$out/viewer.txt" --input-test \
        --width 960 --clipboard-test --codec h264 --ui-pictures "$out/viewer_pictures" > "$out/viewer.out" 2>&1 &
    viewer_pid=$!
    pids+=($viewer_pid)
    sleep 2
    HOME=$home "$agent" --connect "127.0.0.1:$vport" --seconds 20 --report "$out/agent_direct.txt" --clipboard-test \
        --dry-run-commands > "$out/agent_direct.out" 2>&1
    wait "$viewer_pid"
    vwhy=''
    grep -q "RESULT PASS" "$out/viewer.txt" 2> /dev/null || vwhy="$vwhy viewer"
    grep -q "RESULT PASS" "$out/agent_direct.txt" 2> /dev/null || vwhy="$vwhy agent"
    for side in agent_direct viewer; do
        grep -q "test text from the other side received: yes" "$out/$side.txt" 2> /dev/null || vwhy="$vwhy $side-clipboard"
    done
    tail -5 "$out/viewer.txt" 2> /dev/null
    if [ -z "$vwhy" ]; then echo MACOS_VIEWER_PASS; else echo "MACOS_VIEWER_FAIL$vwhy"; fi
else
    echo "MACOS_VIEWER_SKIP the viewer did not build ($(grep -m1 -E '^error' "$out/build_viewer.log"))"
fi

# Nothing secret in what is kept: the server's data and the homes' keys and logins go; the agent's crash reports and
# session list stay.
mkdir -p "$out/agent_state"
cp -R "$home/Library/Logs/Queqiao" "$out/agent_state/" 2> /dev/null || true
cp "$home/Library/Application Support/Queqiao/sessions.log" "$out/agent_state/" 2> /dev/null || true
rm -rf "$data" "$home/Library" "$out/probe"
if [ -z "$why" ]; then finish MACOS_E2E_PASS; else finish "MACOS_E2E_FAIL$why"; fi
