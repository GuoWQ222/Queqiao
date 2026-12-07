#!/usr/bin/env bash
# How sessions end when one side cannot go on, with the mobile core (examples/core_probe) against a queqiao-server of its
# own on 127.0.0.1 and Linux agents on Xvfb, without a phone:
# 1. A PC that fails before the connection is made (its capture refuses a 16-bit screen): the viewer is told why at
#    once, not "no answer from the other side within 30 s" (2026-12-07: a phone to a Mac).
# 2. A viewer killed during its session (a phone's app swiped away on MIUI, 2026-12-07): that PC still lists it as its
#    controller; the next run of the same device ends that session (end_control, as the Android app does when it starts
#    again) and connects again at once.
# 3. The same kill, nobody ending it: how long the PC holds the session by itself (printed, not checked).
# Output in /tmp/queqiao_session_end_probe. Prints SESSION_END_PASS, or SESSION_END_FAIL <why>.
set -u
cd "$(dirname "$0")/.." || exit 1
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$PWD/target}
out=/tmp/queqiao_session_end_probe
rm -rf "$out"; mkdir -p "$out"
export XDG_CONFIG_HOME=$out/config XDG_STATE_HOME=$out/state XDG_RUNTIME_DIR=$out/run
mkdir -p "$XDG_CONFIG_HOME" "$XDG_STATE_HOME"; mkdir -m 700 "$XDG_RUNTIME_DIR"
{ nice -n 10 cargo build -q --release --features queqiao-agent/test-switches -p queqiao-server -p queqiao-agent \
    && nice -n 10 cargo build -q --release -p queqiao-mobile --example core_probe; } > "$out/build.log" 2>&1 || { grep -E "^error" -A6 "$out/build.log" | head -30; echo SESSION_END_FAIL build; exit 0; }
bin=$CARGO_TARGET_DIR/release
pids=()
finish() { kill "${pids[@]}" 2> /dev/null; echo "$1"; exit 0; }
now() { date +%s.%N; }
since() { python3 -c "import sys; print('%.1f' % (float(sys.argv[2]) - float(sys.argv[1])))" "$1" "$(now)"; }
pgrep -f "Xvfb :94 " > /dev/null || { Xvfb :94 -screen 0 1280x720x24 -noreset > "$out/xvfb94.log" 2>&1 & pids+=($!); }
pgrep -f "Xvfb :95 " > /dev/null || { Xvfb :95 -screen 0 1280x720x16 -noreset > "$out/xvfb95.log" 2>&1 & pids+=($!); }
sleep 1
DISPLAY=:94 xclock -update 1 -geometry 300x300+100+100 > /dev/null 2>&1 &
pids+=($!)
data=$out/server
init=$("$bin/queqiao-server" init --data "$data" 2>&1)
pin=$(printf '%s\n' "$init" | grep -o 'fingerprint: [0-9a-f]\{64\}' | head -1 | cut -d' ' -f2)
[ -n "$pin" ] || finish "SESSION_END_FAIL server init"
password=$(head -c 16 /dev/urandom | od -An -tx1 | tr -d ' \n')
printf '%s\n' "$password" | "$bin/queqiao-server" add-user tester --data "$data" > /dev/null 2>&1
port=$(( 47600 + RANDOM % 300 ))
"$bin/queqiao-server" serve --listen "127.0.0.1:$port" --data "$data" --public-ip 127.0.0.1 --turn-port 0 \
    > "$out/server.txt" 2>&1 &
pids+=($!)
for _ in $(seq 50); do (exec 3<> "/dev/tcp/127.0.0.1/$port") 2> /dev/null && break; sleep 0.2; done
agent() { # agent <display> <device> <sessions> <name of its files>
    DISPLAY=$1 "$bin/queqiao-agent" --server "127.0.0.1:$port" --pin "$pin" --user tester --password "$password" \
        --test-device "$2" --sessions "$3" --seconds 240 --report "$out/$4_report.txt" > "$out/$4.txt" 2>&1 &
    pids+=($!)
}
probe() { # probe <folder> <device> <seconds> <output>
    "$bin/examples/core_probe" "$out/$1" "127.0.0.1:$port" "$pin" tester "$password" "$2" "$3" > "$out/$4" 2>&1
}
streaming() { # streaming <output>: frames with a round trip came
    for _ in $(seq 60); do grep -q '"rtt_ms":[0-9]' "$out/$1" 2> /dev/null && return 0; sleep 0.5; done
    return 1
}
mkdir -p "$out/phone" "$out/phone_held"

# 1. The capture fails on that PC: the viewer is told why, at once.
agent :95 probe-depth16 1 agent_depth16
sleep 3
start=$(now)
probe phone probe-depth16 40 probe_depth16.txt
took=$(since "$start")
failed=$(grep -m1 '"state":"failed"' "$out/probe_depth16.txt" | cut -c1-300)
echo "1. failed after ${took} s (login, list, connect): $failed"
case $failed in
    *"that PC could not start the session: "*) ;;
    *) finish "SESSION_END_FAIL 1: the viewer was not told why: ${failed:-no failed event}" ;;
esac
python3 -c "import sys; sys.exit(0 if float(sys.argv[1]) < 15 else 1)" "$took" || finish "SESSION_END_FAIL 1: told after $took s"

# 2. A viewer killed during its session; its next run ends what it left and connects again.
agent :94 probe-left 2 agent_left
sleep 3
"$bin/examples/core_probe" "$out/phone" "127.0.0.1:$port" "$pin" tester "$password" probe-left 60 > "$out/probe_killed.txt" 2>&1 &
killed=$!
streaming probe_killed.txt || finish "SESSION_END_FAIL 2: the first session never streamed"
kill -9 "$killed"; wait "$killed" 2> /dev/null
start=$(now)
QQ_PROBE_LEFT=1 probe phone probe-left 8 probe_left.txt
grep -v '^event: ' "$out/probe_left.txt" | tail -3
echo "2. the next run done $(since "$start") s after the kill"
grep -q "the session left behind ended" "$out/probe_left.txt" || finish "SESSION_END_FAIL 2: the session left behind was not ended"
grep -q CORE_PROBE_PASS "$out/probe_left.txt" || finish "SESSION_END_FAIL 2: no session after ending the one left behind"
for _ in $(seq 40); do [ -s "$out/agent_left_report.txt" ] && break; sleep 0.5; done
grep -E "session [0-9]|ended|failed" "$out/agent_left_report.txt" 2> /dev/null | head -8

# 3. The same kill, nobody ending the session: the PC gives up on the viewer by itself.
agent :94 probe-held 1 agent_held
sleep 3
"$bin/examples/core_probe" "$out/phone_held" "127.0.0.1:$port" "$pin" tester "$password" probe-held 60 > "$out/probe_held.txt" 2>&1 &
killed=$!
streaming probe_held.txt || finish "SESSION_END_FAIL 3: the session never streamed"
kill -9 "$killed"; wait "$killed" 2> /dev/null
start=$(now)
for _ in $(seq 240); do [ -s "$out/agent_held_report.txt" ] && break; sleep 0.5; done
echo "3. the PC ended the session of the killed viewer by itself after $(since "$start") s"
grep -E "session [0-9]|ended|lost" "$out/agent_held_report.txt" 2> /dev/null | head -5
finish SESSION_END_PASS
