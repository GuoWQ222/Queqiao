#!/usr/bin/env bash
# TURN over TCP, end to end on Linux (2026-12-01: a relay whose provider sends UDP from it by a slower route than TCP):
# an account server of its own on 127.0.0.1 with its own relay over UDP ("z-main", on 127.0.0.2: each relay has its own
# address, as relays do, so a choice of relay by address names one), and a relay "hong-kong-2" that prefers TCP
# (--prefer-tcp, on 127.0.0.1) joined to it; the Linux agent on Xvfb :93 and viewers (throwaway devices of the same
# account, --test-device) on :94, sessions 1 and 2 forced through a relay (--force network:relay):
#   1. hong-kong-2 says it serves clients over TCP; both relays join;
#   2. a viewer that chose hong-kong-2 (relay:hong-kong-2) and an agent that did not: both ends reach it over TCP (the
#      agent gets it first because the viewer chose it: it relays only between its own allocations), the session passes
#      through it, and it relays between its two allocations inside; both ends send to it over UDP with the token of
#      their allocation, what comes from it over TCP (2026-12-01: TCP to the Hong Kong relay waited for every lost
#      packet, up to 645 ms);
#   3. the same with an agent that cannot reach relays over TCP (tcp:off, as a program from before it): the server
#      does not give hong-kong-2 to that pair, and the session goes through z-main over UDP;
#   4. a session that starts direct, the agent's relay z-main (the account server's own comes first among equals), and
#      the viewer's choices during it (--relay-test): always through a relay (z-main), then the first relay server by
#      name, hong-kong-2: the agent gathers again with it ("restart-relay") and the session goes through it over TCP; then
#      direct again (found 2026-12-01: the switch froze the session, the agent having no allocation on that relay);
#      at each change of path the agent's bandwidth estimator is made anew (found 2026-12-01: moved from a direct path
#      to a relay in Hong Kong, the estimate fell from 29.4 to 0.4 Mbit/s and took 10 s to come back);
#   5. a relay over UDP ("a2", on 127.0.0.3) that joins after an agent logged in: the agent measures it again
#      (remeasure:8, 30 s for people), and follows the viewer's choice of it during a session (relayed through a2: a
#      viewer's relay there reaches nothing else here), then the automatic choice again (found 2026-12-01: a choice
#      of relay moved only the viewer's side). Also: the server ranks a viewer's first session with that viewer's
#      round trips (it waits for its first measurement after the login).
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
turn_tcp=$(( base + 40 )); turn_udp=$(( base + 41 ))
"$bin/queqiao-server" serve --listen "127.0.0.1:$port" --data "$data" --public-ip 127.0.0.2 --turn-port "$turn_udp" \
    --relay-ports "$(( base + 20 ))-$(( base + 39 ))" --relay-name z-main > "$out/server.txt" 2>&1 < /dev/null &
pids+=($!)
for _ in $(seq 50); do (exec 3<> "/dev/tcp/127.0.0.1/$port") 2> /dev/null && break; sleep 0.2; done

relay() {
    local name=$1 first=$2 turn=$3
    "$bin/queqiao-server" relay --central "127.0.0.1:$port" --pin "$pin" --public-ip 127.0.0.1 --turn-port "$turn" \
        --relay-ports "$first-$(( first + 19 ))" --data "$out/$name" "${@:4}" > "$out/$name.txt" 2>&1 < /dev/null &
    pids+=($!)
}
for name in hong-kong-2; do
    "$bin/queqiao-server" add-relay "$name" --data "$data" 2> /dev/null \
        | "$bin/queqiao-server" relay-key --data "$out/$name" > "$out/${name}_key.txt" 2>&1
done
relay hong-kong-2 "$base" "$turn_tcp" --prefer-tcp
# 1. It joins, over TCP; the account server's own relay is on UDP.
wait_for "$out/server.txt" "relay hong-kong-2 joined" 15
check "$out/server.txt" "relay hong-kong-2 joined" "relay hong-kong-2 joined"
check "$out/server.txt" "STUN/TURN on UDP and TCP 0.0.0.0:$turn_udp for 127.0.0.2" "the account server's own relay"
check "$out/hong-kong-2.txt" "clients over TCP, relaying between its own allocations only" "hong-kong-2 serves clients over TCP"
# Their reports carry where they are and that hong-kong-2 wants TCP: give them a few.
sleep 3

account="--server 127.0.0.1:$port --pin $pin --user alice --password $password"

# 2. The viewer chose hong-kong-2; the agent did not: both reach it over TCP.
# shellcheck disable=SC2086
DISPLAY=:93 "$bin/queqiao-agent" $account --test-device agent-tcp --sessions 1 --seconds 60 --force network:relay \
    --report "$out/agent1.txt" > "$out/agent1.out" 2>&1 < /dev/null &
agent=$!
pids+=($agent)
sleep 3
# shellcheck disable=SC2086
DISPLAY=:94 "$bin/queqiao-viewer" $account --test-device viewer1 --device agent-tcp --seconds 12 --width 640 \
    --force network:relay,relay:hong-kong-2 --report "$out/viewer1.txt" > "$out/viewer1.out" 2>&1 < /dev/null
for _ in $(seq 40); do kill -0 "$agent" 2> /dev/null || break; sleep 0.5; done
kill "$agent" 2> /dev/null
check "$out/viewer1.txt" "relay hong-kong-2 first (chosen)" "session 1: the viewer asked hong-kong-2 first"
check "$out/viewer1.txt" "(TURN server 127.0.0.1:$turn_tcp over TCP)" "session 1: the viewer's relay over TCP"
check "$out/viewer1.txt" "relayed through 127.0.0.1:$turn_tcp over TCP (hong-kong-2) to 127.0.0.1:" "session 1: the viewer relayed through hong-kong-2"
check "$out/viewer1.txt" "RESULT PASS" "session 1: the session passed"
check "$out/agent1.txt" "(TURN server 127.0.0.1:$turn_tcp over TCP)" "session 1: the agent's relay over TCP"
check "$out/agent1.txt" "relayed through 127.0.0.1:$turn_tcp over TCP (hong-kong-2) to 127.0.0.1:" "session 1: the agent relayed through hong-kong-2"
check "$out/hong-kong-2.txt" "TURN: relaying between two allocations of this server" "session 1: hong-kong-2 relayed inside"
check "$out/hong-kong-2.txt" "TURN: a TCP client sends over UDP (its token taken)" "session 1: hong-kong-2 took a token over UDP"
check "$out/viewer1.txt" "TURN: data to the relay goes over UDP now" "session 1: the viewer sent to hong-kong-2 over UDP"
check "$out/agent1.txt" "TURN: data to the relay goes over UDP now" "session 1: the agent sent to hong-kong-2 over UDP"

# 3. An agent that cannot reach relays over TCP: hong-kong-2 is not given to the pair, the session goes through z-main
# over UDP.
# shellcheck disable=SC2086
DISPLAY=:93 "$bin/queqiao-agent" $account --test-device agent-udp --sessions 1 --seconds 60 \
    --force network:relay,tcp:off --report "$out/agent2.txt" > "$out/agent2.out" 2>&1 < /dev/null &
agent=$!
pids+=($agent)
sleep 3
# shellcheck disable=SC2086
DISPLAY=:94 "$bin/queqiao-viewer" $account --test-device viewer2 --device agent-udp --seconds 12 --width 640 \
    --force network:relay,relay:hong-kong-2 --report "$out/viewer2.txt" > "$out/viewer2.out" 2>&1 < /dev/null
for _ in $(seq 40); do kill -0 "$agent" 2> /dev/null || break; sleep 0.5; done
kill "$agent" 2> /dev/null
check "$out/viewer2.txt" "relay hong-kong-2 chosen, but not given to this session" "session 2: hong-kong-2 not given to the pair"
check "$out/viewer2.txt" "relayed through 127.0.0.2:$turn_udp.* (z-main) to 127.0.0.2:" "session 2: the viewer relayed through z-main"
absent "$out/agent2.txt" "over TCP" "session 2: UDP-only agent"
check "$out/viewer2.txt" "RESULT PASS" "session 2: the session passed"
check "$out/agent2.txt" "relayed through 127.0.0.2:$turn_udp (z-main) to 127.0.0.2:" "session 2: the agent relayed through z-main"

# 4. Switched to hong-kong-2 during a session whose agent started on z-main.
# shellcheck disable=SC2086
DISPLAY=:93 "$bin/queqiao-agent" $account --test-device agent-switch --sessions 1 --seconds 120 \
    --report "$out/agent3.txt" > "$out/agent3.out" 2>&1 < /dev/null &
agent=$!
pids+=($agent)
sleep 3
# shellcheck disable=SC2086
DISPLAY=:94 "$bin/queqiao-viewer" $account --test-device viewer3 --device agent-switch --seconds 60 --width 640 \
    --relay-test --report "$out/viewer3.txt" > "$out/viewer3.out" 2>&1 < /dev/null
for _ in $(seq 40); do kill -0 "$agent" 2> /dev/null || break; sleep 0.5; done
kill "$agent" 2> /dev/null
check "$out/viewer3.txt" "relay test: relay server hong-kong-2 chosen" "session 3: hong-kong-2 chosen during the session"
check "$out/viewer3.txt" "the agent asked to gather with the relay 127.0.0.1 too" "session 3: the agent asked to follow"
check "$out/viewer3.txt" "over TCP (hong-kong-2) to" "session 3: the viewer relayed through hong-kong-2 over TCP"
check "$out/viewer3.txt" "relay test: PASS" "session 3: the relay test passed (relayed, hong-kong-2, direct again)"
check "$out/agent3.txt" "the viewer's relay 127.0.0.1: gathering again with it first" "session 3: the agent followed"
check "$out/agent3.txt" "(TURN server 127.0.0.1:$turn_tcp over TCP)" "session 3: the agent's relay over TCP"
check "$out/agent3.txt" "the path changed: the estimate starts again from" "session 3: the agent's estimate made anew at each change of path"

# The first session of a viewer that had just logged in: ranked with its own round trips.
first_line=$(grep -m1 "relays for a viewer session" "$out/server.txt")
if echo "$first_line" | grep -qE "relays for a viewer session: [a-z0-9-]+ \([0-9]+\+[0-9]+ ms\)"; then
    echo "STEP_PASS the first session ranked with the new viewer's round trips"
else
    echo "STEP_FAIL the first session ranked with the new viewer's round trips ($first_line)"
    failed="$failed first-rtts"
fi

# 5. A relay that joins after the agent logged in; the viewer's choice of it, followed.
# shellcheck disable=SC2086
DISPLAY=:93 "$bin/queqiao-agent" $account --test-device agent-follow --sessions 1 --seconds 150 --force remeasure:8 \
    --report "$out/agent5.txt" > "$out/agent5.out" 2>&1 < /dev/null &
agent=$!
pids+=($agent)
sleep 3
"$bin/queqiao-server" add-relay a2 --data "$data" 2> /dev/null | "$bin/queqiao-server" relay-key --data "$out/a2" \
    > "$out/a2_key.txt" 2>&1
turn_a2=$(( base + 42 ))
"$bin/queqiao-server" relay --central "127.0.0.1:$port" --pin "$pin" --public-ip 127.0.0.3 --turn-port "$turn_a2" \
    --relay-ports "$(( base + 60 ))-$(( base + 79 ))" --data "$out/a2" > "$out/a2.txt" 2>&1 < /dev/null &
pids+=($!)
wait_for "$out/server.txt" "relay a2 joined" 15
check "$out/server.txt" "relay a2 joined" "a2 joined after the agent logged in"
# Its first report, then the agent's measurement again (8 s after its login).
sleep 12
# shellcheck disable=SC2086
DISPLAY=:94 "$bin/queqiao-viewer" $account --test-device viewer5 --device agent-follow --seconds 60 --width 640 \
    --relay-test --relay-test-server a2 --report "$out/viewer5.txt" > "$out/viewer5.out" 2>&1 < /dev/null
for _ in $(seq 40); do kill -0 "$agent" 2> /dev/null || break; sleep 0.5; done
kill "$agent" 2> /dev/null
check "$out/viewer5.txt" "relay test: relay server a2 chosen" "session 5: a2 chosen during the session"
check "$out/viewer5.txt" "the agent asked to gather with the relay 127.0.0.3 too" "session 5: the agent asked to follow a2"
check "$out/viewer5.txt" "relayed through 127.0.0.3:$turn_a2.* (a2) to 127.0.0.3:" "session 5: relayed through a2"
check "$out/viewer5.txt" "the agent asked to go back to the automatic relay too" "session 5: the agent asked back to automatic"
check "$out/viewer5.txt" "relay test: PASS" "session 5: the relay test passed (relayed, a2, direct again)"
check "$out/agent5.txt" "the viewer's relay 127.0.0.3: gathering again with it first" "session 5: the agent followed a2"
check "$out/agent5.txt" "candidate relayed 127.0.0.3:" "session 5: the agent's relay on a2"
check "$out/agent5.txt" "the viewer went back to the automatic relay: gathering again" "session 5: the agent back to automatic"
# Back to automatic, the server ranks again: the agent's relay is the nearest (all equal here: the account server's own,
# z-main on 127.0.0.2), no longer a2 (2026-12-02: the session stayed on the relay chosen).
after_auto=$(sed -n '/the viewer went back to the automatic relay/,$p' "$out/agent5.txt" | grep -m1 "candidate relayed")
case "$after_auto" in
    *"candidate relayed 127.0.0.2:"*) echo "STEP_PASS session 5: back to automatic, the agent's relay is z-main again" ;;
    *) failed="$failed (session 5: back to automatic, the agent's relay: ${after_auto:-none})"
       echo "STEP_FAIL session 5: back to automatic, the agent's relay: ${after_auto:-none}" ;;
esac
if grep -qE "relays for a agent session: a2 \([0-9]+\+[0-9]+ ms\)" "$out/server.txt"; then
    echo "STEP_PASS session 5: the agent measured a2 again after it joined"
else
    echo "STEP_FAIL session 5: the agent measured a2 again after it joined"
    failed="$failed remeasure"
fi

if [ -n "$failed" ]; then
    finish "TURN_TCP_FAIL$failed"
fi
finish TURN_TCP_PASS
