#!/usr/bin/env bash
# Automatic failover (crates/queqiao-server/src/failover.rs), end to end on Linux on 127.0.0.1: an account server (A),
# a standby (S) and three relays (r1, r2, r3); the four relay servers are the voters (3 needed):
#   1. failover goes on once the voters are linked with this version (`failover on` checks status.json); a viewer
#      (a throwaway device, --test-device) logs in to A and keeps S as its standby;
#   2. two relays stop: A has 2 of 4 voters; after its lease it is fenced, and a login fails (A and S both refuse
#      programs); the relays come back: A serves again once it has held a majority;
#   3. A stops: the relays link to S; after holding a majority S asks for their promises, takes over in term 1 and
#      serves: a user added on A just before logs in through it;
#   4. A starts again: the relays tell it of term 1: it is superseded and never serves; logins still go to S.
# Everything the programs keep goes into the test's own folder (XDG_CONFIG_HOME, XDG_STATE_HOME, XDG_RUNTIME_DIR).
# Prints STEP_PASS / STEP_FAIL lines and FAILOVER_PASS or FAILOVER_FAIL <steps>. About 10 minutes: the real lease and
# hold times. Needs Xvfb.
# Usage: scripts/run_failover_linux.sh (CARGO_TARGET_DIR from the environment).
set -u
cd "$(dirname "$0")/.." || exit 1
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$PWD/target}
out=/tmp/queqiao_failover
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
nice -n 10 cargo build -q --release --features queqiao-viewer/test-switches -p queqiao-viewer -p queqiao-server \
    > "$out/build.log" 2>&1 || { grep -E "^error" -A6 "$out/build.log" | head -30; finish "FAILOVER_FAIL build"; }
bin=$CARGO_TARGET_DIR/release
pgrep -f "Xvfb :97 " > /dev/null || { Xvfb :97 -screen 0 1280x720x24 -noreset > "$out/xvfb97.log" 2>&1 < /dev/null & pids+=($!); }
sleep 1

failed=''
pass() { echo "STEP_PASS $1"; }
fail() { echo "STEP_FAIL $1"; failed="$failed $2"; }
check() {
    if grep -q -- "$2" "$1" 2> /dev/null; then pass "$3"; else fail "$3 (no \"$2\" in $(basename "$1"))" "$4"; fi
}
wait_for() {
    for _ in $(seq $(( $3 * 5 ))); do grep -q -- "$2" "$1" 2> /dev/null && return 0; sleep 0.2; done
    return 1
}
secret() { head -c 16 /dev/urandom | od -An -tx1 | tr -d ' \n'; }
stamp() { echo "[$(date +%T)] $*"; }

base=$(( 40000 + RANDOM % 20000 ))
pa=$base; ps_=$(( base + 1 ))
a=$out/a; s=$out/s
pin_a=$("$bin/queqiao-server" init --data "$a" --name 127.0.0.1 2>&1 | grep -o 'fingerprint: [0-9a-f]\{64\}' | head -1 | cut -d' ' -f2)
pin_s=$("$bin/queqiao-server" init --data "$s" --name 127.0.0.1 2>&1 | grep -o 'fingerprint: [0-9a-f]\{64\}' | head -1 | cut -d' ' -f2)
[ -n "$pin_a" ] && [ -n "$pin_s" ] || finish "FAILOVER_FAIL init"
alice=$(secret); bob=$(secret)
printf '%s\n' "$alice" | "$bin/queqiao-server" add-user alice --data "$a" > "$out/add_alice.txt" 2>&1
for name in s r1 r2 r3; do
    "$bin/queqiao-server" add-relay "$name" --data "$a" 2> /dev/null \
        | "$bin/queqiao-server" relay-key --data "$out/$name" > "$out/${name}_key.txt" 2>&1
done
"$bin/queqiao-server" approve-standby s "127.0.0.1:$ps_" "$pin_s" --data "$a" || finish "FAILOVER_FAIL standby approval"
centrals=(--central "127.0.0.1:$pa" --pin "$pin_a" --central "127.0.0.1:$ps_" --pin "$pin_s")
start_a() {
    "$bin/queqiao-server" serve --listen "127.0.0.1:$pa" --data "$a" --public-ip 127.0.0.1 --turn-port $(( base + 2 )) \
        --relay-ports "$(( base + 10 ))-$(( base + 29 ))" --relay-private --relay-name a > "$out/$1.txt" 2>&1 < /dev/null &
    server=$!
    pids+=($server)
}
# relay <name> <index> [--standby ...]
start_relay() {
    local name=$1 index=$2
    shift 2
    "$bin/queqiao-server" relay "${centrals[@]}" --public-ip 127.0.0.1 --turn-port $(( base + 3 + index )) \
        --relay-ports "$(( base + 30 + 20 * index ))-$(( base + 49 + 20 * index ))" --relay-private --data "$out/$name" "$@" \
        >> "$out/$name.txt" 2>&1 < /dev/null &
    eval "pid_$name=$!"
    pids+=($!)
}
list() {
    # shellcheck disable=SC2086
    DISPLAY=:97 timeout 120 "$bin/queqiao-viewer" --server "127.0.0.1:$pa" --pin "$pin_a" --user "$1" --password "$2" \
        --test-device "lister" --list --report "$out/$3.txt" > "$out/$3.out" 2>&1 < /dev/null
}

# 1. Everything up; failover on once the voters are linked with this version.
start_a a1
for _ in $(seq 50); do (exec 3<> "/dev/tcp/127.0.0.1/$pa") 2> /dev/null && break; sleep 0.2; done
start_relay s 0 --standby --accounts-port "$ps_"
start_relay r1 1; start_relay r2 2; start_relay r3 3
wait_for "$out/s.txt" "standby: the full copy is done" 30
check "$out/s.txt" "standby: the full copy is done" "the standby got a full copy" copy
stamp "waiting for the account server's first status (a minute)"
wait_for "$a/status.json" '"name": "r3"' 90
"$bin/queqiao-server" failover on --data "$a" > "$out/failover_on.txt" 2>&1
if grep -q "^failover on" "$out/failover_on.txt"; then
    pass "failover goes on with the voters linked: $(head -1 "$out/failover_on.txt")"
else
    fail "failover on: $(cat "$out/failover_on.txt")" failover-on
    "$bin/queqiao-server" failover on --force --data "$a" > /dev/null 2>&1
fi
sleep 3
list alice "$alice" list1
check "$out/list1.txt" "RESULT PASS" "alice logs in to the account server" login1
check "$XDG_CONFIG_HOME/queqiao/approved_standbys_test.json" "127.0.0.1:$ps_" "the login keeps the approved standby" standby-kept

# 2. Two relays stop: fenced after the lease; back: serving after holding a majority.
stamp "two relays stop"
kill "$pid_r1" "$pid_r2"
if wait_for "$out/a1.txt" "failover: FENCED" 100; then pass "A is fenced without a majority"; else fail "A is fenced without a majority" fenced; fi
list alice "$alice" list2
if grep -q "RESULT PASS" "$out/list2.txt" 2> /dev/null; then fail "no login while A is fenced" fenced-login; else pass "no login while A is fenced (A and S refuse programs)"; fi
start_relay r1 1; start_relay r2 2
stamp "the relays are back"
if wait_for "$out/a1.txt" "failover: serving in term 0" 150; then pass "A serves again after holding a majority"; else fail "A serves again" unfenced; fi
list alice "$alice" list3
check "$out/list3.txt" "RESULT PASS" "alice logs in to A again" login3

# 3. A stops: S takes over.
printf '%s\n' "$bob" | "$bin/queqiao-server" add-user bob --data "$a" > "$out/add_bob.txt" 2>&1
sleep 5
stamp "A stops"
kill -9 "$server"; wait "$server" 2> /dev/null
if wait_for "$out/s.txt" "failover: TAKING OVER" 260; then pass "S takes over: $(grep -o 'TAKING OVER.*' "$out/s.txt" | head -1)"; else fail "S takes over" take-over; fi
wait_for "$out/s.txt" "failover on: serving (term 1)" 20
check "$out/s.txt" "failover on: serving (term 1)" "S starts as the account server in term 1" serving1
check "$out/r1.txt" "relay: term 1 is served" "the relays keep term 1" term-kept
sleep 3
list bob "$bob" list4
check "$out/list4.txt" "RESULT PASS" "bob (added on A just before) logs in after A stopped" login4
check "$out/list4.txt" "connected to its standby 127.0.0.1:$ps_" "through the standby that took over" via-standby

# 4. A starts again: superseded, never serves.
stamp "A starts again"
start_a a2
wait_for "$a/failover.json" '"superseded": 1' 60
check "$a/failover.json" '"superseded": 1' "the relays tell A of term 1: superseded" superseded
list alice "$alice" list5
check "$out/list5.txt" "RESULT PASS" "alice still logs in" login5
check "$out/list5.txt" "connected to its standby 127.0.0.1:$ps_" "through S, not the old account server" via-standby2
sleep 20
if grep -q "failover: serving" "$out/a2.txt"; then fail "the old account server never serves again" a-serves; else pass "the old account server never serves again"; fi

if [ -n "$failed" ]; then
    finish "FAILOVER_FAIL$failed"
fi
finish FAILOVER_PASS
