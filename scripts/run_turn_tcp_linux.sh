#!/usr/bin/env bash
# TURN over TCP, end to end on Linux (2026-12-01: a relay whose provider sends UDP from it by a slower route than TCP):
# an account server of its own on 127.0.0.1 without a relay of its own (--turn-port 0), a relay "hk" that prefers TCP
# (--prefer-tcp) and a relay "r1" over UDP, joined to it; the Linux agent on Xvfb :93 and viewers (throwaway devices of
# the same account, --test-device) on :94, every session forced through a relay (--force network:relay):
#   1. hk says it serves clients over TCP; both relays join;
#   2. a viewer that chose hk (relay:hk) and an agent that did not: both ends reach hk over TCP (the agent gets it first
#      because the viewer chose it: hk relays only between its own allocations), the session passes through it, and
#      hk relays between its two allocations inside;
#   3. the same with an agent that cannot reach relays over TCP (tcp:off, as a program from before it): the server
#      does not give hk to that pair, and the session goes through r1 over UDP.
# Everything the programs keep goes into the test's own folder (XDG_CONFIG_HOME, XDG_STATE_HOME, XDG_RUNTIME_DIR).
# Prints the steps and TURN_TCP_PASS or TURN_TCP_FAIL <why>. Needs Xvfb, xclock.
# Usage: scripts/run_turn_tcp_linux.sh (CARGO_TARGET_DIR from the environment).
set -u
cd "$(dirname "$0")/.." || exit 1
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$PWD/target}
out=/tmp/queqiao_turn_tcp
rm -rf "$out"; mkdir -p "$out"
export XDG_CONFIG_HOME=$out/config XDG_STATE_HOME=$out/state XDG_RUNTIME_DIR=$out/run
mkdir -p "$XDG_CONFIG_HOME" "$XDG_STATE_HOME"
mkdir -m 700 "$XDG_RUNTIME_DIR"
pids=()
finish() {
    kill "${pids[@]}" 2> /dev/null
    echo "$1"
    exit 0
}
nice -n 10 cargo build -q --release --features queqiao-agent/test-switches,queqiao-viewer/test-switches \
    -p queqiao-agent -p queqiao-viewer -p queqiao-server > "$out/build.log" 2>&1 \
    || { grep -E "^error" -A6 "$out/build.log" | head -30; finish "TURN_TCP_FAIL build"; }
bin=$CARGO_TARGET_DIR/release
for display in 93 94; do
    pgrep -f "Xvfb :$display " > /dev/null || { Xvfb ":$display" -screen 0 1280x720x24 -noreset > "$out/xvfb$display.log" 2>&1 < /dev/null & pids+=($!); }
done
sleep 1
DISPLAY=:93 xclock -update 1 -geometry 300x300+100+100 > /dev/null 2>&1 < /dev/null &
pids+=($!)

failed=''
check() {
    if grep -q -- "$2" "$1" 2> /dev/null; then
        echo "STEP_PASS $3"
    else
        echo "STEP_FAIL $3 (no \"$2\" in $(basename "$1"))"
        failed="$failed $3"
    fi
}
absent() {
    if grep -q -- "$2" "$1" 2> /dev/null; then
        echo "STEP_FAIL $3 (\"$2\" in $(basename "$1"))"
        failed="$failed $3"
    else
        echo "STEP_PASS $3"
    fi
}
# Waits up to $3 seconds for "$2" in file $1.
wait_for() {
    for _ in $(seq $(( $3 * 5 ))); do grep -q -- "$2" "$1" 2> /dev/null && return 0; sleep 0.2; done
    return 1
}

data=$out/server
init=$("$bin/queqiao-server" init --data "$data" 2>&1)
pin=$(printf '%s\n' "$init" | grep -o 'fingerprint: [0-9a-f]\{64\}' | head -1 | cut -d' ' -f2)
[ -n "$pin" ] || finish "TURN_TCP_FAIL server init"
password=$(head -c 16 /dev/urandom | od -An -tx1 | tr -d ' \n')
printf '%s\n' "$password" | "$bin/queqiao-server" add-user alice --data "$data" > "$out/add_user.txt" 2>&1
base=$(( 49000 + RANDOM % 1000 ))
port=$(( base + 50 ))
"$bin/queqiao-server" serve --listen "127.0.0.1:$port" --data "$data" --public-ip 127.0.0.1 --turn-port 0 \
    > "$out/server.txt" 2>&1 < /dev/null &
pids+=($!)
for _ in $(seq 50); do (exec 3<> "/dev/tcp/127.0.0.1/$port") 2> /dev/null && break; sleep 0.2; done

relay() {
    local name=$1 first=$2 turn=$3
    "$bin/queqiao-server" relay --central "127.0.0.1:$port" --pin "$pin" --public-ip 127.0.0.1 --turn-port "$turn" \
        --relay-ports "$first-$(( first + 19 ))" --data "$out/$name" "${@:4}" > "$out/$name.txt" 2>&1 < /dev/null &
    pids+=($!)
}
for name in hk r1; do
    "$bin/queqiao-server" add-relay "$name" --data "$data" 2> /dev/null \
        | "$bin/queqiao-server" relay-key --data "$out/$name" > "$out/${name}_key.txt" 2>&1
done
turn_hk=$(( base + 40 )); turn_r1=$(( base + 41 ))
relay hk "$base" "$turn_hk" --prefer-tcp
relay r1 "$(( base + 20 ))" "$turn_r1"
# 1. Both join, hk over TCP.
wait_for "$out/server.txt" "relay hk joined" 15; wait_for "$out/server.txt" "relay r1 joined" 15
check "$out/server.txt" "relay hk joined" "relay hk joined"
check "$out/server.txt" "relay r1 joined" "relay r1 joined"
check "$out/hk.txt" "clients over TCP, relaying between its own allocations only" "hk serves clients over TCP"
# Their reports carry where they are and that hk wants TCP: give them a few.
sleep 3

account="--server 127.0.0.1:$port --pin $pin --user alice --password $password"

# 2. The viewer chose hk; the agent did not: both reach it over TCP.
# shellcheck disable=SC2086
DISPLAY=:93 "$bin/queqiao-agent" $account --test-device agent-tcp --sessions 1 --seconds 60 --force network:relay \
    --report "$out/agent1.txt" > "$out/agent1.out" 2>&1 < /dev/null &
agent=$!
pids+=($agent)
sleep 3
# shellcheck disable=SC2086
DISPLAY=:94 "$bin/queqiao-viewer" $account --test-device viewer1 --device agent-tcp --seconds 12 --width 640 \
    --force network:relay,relay:hk --report "$out/viewer1.txt" > "$out/viewer1.out" 2>&1 < /dev/null
for _ in $(seq 40); do kill -0 "$agent" 2> /dev/null || break; sleep 0.5; done
kill "$agent" 2> /dev/null
check "$out/viewer1.txt" "relay hk first (chosen)" "session 1: the viewer asked hk first"
check "$out/viewer1.txt" "(TURN server 127.0.0.1:$turn_hk over TCP)" "session 1: the viewer's relay over TCP"
check "$out/viewer1.txt" "relayed through 127.0.0.1:$turn_hk over TCP (hk) to 127.0.0.1:" "session 1: the viewer relayed through hk"
check "$out/viewer1.txt" "RESULT PASS" "session 1: the session passed"
check "$out/agent1.txt" "(TURN server 127.0.0.1:$turn_hk over TCP)" "session 1: the agent's relay over TCP"
check "$out/agent1.txt" "relayed through 127.0.0.1:$turn_hk over TCP (hk) to 127.0.0.1:" "session 1: the agent relayed through hk"
check "$out/hk.txt" "TURN: relaying between two allocations of this server" "session 1: hk relayed inside"

# 3. An agent that cannot reach relays over TCP: hk is not given to the pair, the session goes through r1 over UDP.
# shellcheck disable=SC2086
DISPLAY=:93 "$bin/queqiao-agent" $account --test-device agent-udp --sessions 1 --seconds 60 \
    --force network:relay,tcp:off --report "$out/agent2.txt" > "$out/agent2.out" 2>&1 < /dev/null &
agent=$!
pids+=($agent)
sleep 3
# shellcheck disable=SC2086
DISPLAY=:94 "$bin/queqiao-viewer" $account --test-device viewer2 --device agent-udp --seconds 12 --width 640 \
    --force network:relay,relay:hk --report "$out/viewer2.txt" > "$out/viewer2.out" 2>&1 < /dev/null
for _ in $(seq 40); do kill -0 "$agent" 2> /dev/null || break; sleep 0.5; done
kill "$agent" 2> /dev/null
check "$out/viewer2.txt" "relay hk chosen, but not given to this session" "session 2: hk not given to the pair"
check "$out/viewer2.txt" "relayed through 127.0.0.1:$turn_r1 (r1) to 127.0.0.1:" "session 2: the viewer relayed through r1"
absent "$out/viewer2.txt" "over TCP" "session 2: nothing over TCP"
check "$out/viewer2.txt" "RESULT PASS" "session 2: the session passed"
check "$out/agent2.txt" "relayed through 127.0.0.1:$turn_r1 (r1) to 127.0.0.1:" "session 2: the agent relayed through r1"

if [ -n "$failed" ]; then
    finish "TURN_TCP_FAIL$failed"
fi
finish TURN_TCP_PASS
