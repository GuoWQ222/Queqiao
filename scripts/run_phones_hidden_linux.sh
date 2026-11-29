#!/usr/bin/env bash
# Phones are never controlled, so no device list shows them (the user, 2026-11-29: "Android and iOS prohibits being
# controlled. Their device names shouldnt appear on pc's device list"), end to end on Linux: a queqiao-server of its
# own on 127.0.0.1 and one account, then
#   1. two "phones" log in (viewer test devices whose logins say android and ios: QUEQIAO_FORCE=platform:<word>, which
#      only test builds take), a device as programs before platforms (platform:none) and one naming a word the server
#      does not know (platform:harmonyos): the server keeps android and ios, and nothing for the other two;
#   2. the Linux agent (a PC) with its main window (--test-main-window, on Xvfb :94): its device list names this PC and
#      the two without a platform (listed as PCs, as before), but no phone;
#   3. the Linux viewer's device list (--list prints what the list shows) while the agent is online: the same, the agent
#      online, and the phones named on a line of their own (they are on the account, only not listed); the server
#      keeps linux for the agent and the viewer, which name no platform by a switch;
#   4. a phone's own list (a phone controls no other phone): the PCs, no phone.
# Everything the programs keep goes into the test's own folder (XDG_CONFIG_HOME, XDG_STATE_HOME, XDG_RUNTIME_DIR).
# Prints the steps and PHONES_PASS or PHONES_FAIL <why>. Needs Xvfb and python3 (to read the server's database).
# Usage: scripts/run_phones_hidden_linux.sh (CARGO_TARGET_DIR from the environment).
set -u
cd "$(dirname "$0")/.." || exit 1
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$PWD/target}
out=/tmp/queqiao_phones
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
# The same features as the other Linux runs (run_takeover_linux.sh), so one build serves them all.
started=$(date +%s)
nice -n 10 cargo build -q --release --features queqiao-agent/test-switches,queqiao-viewer/test-switches \
    -p queqiao-agent -p queqiao-viewer -p queqiao-server > "$out/build.log" 2>&1 \
    || { grep -E "^error" -A6 "$out/build.log" | head -30; finish "PHONES_FAIL build"; }
echo "built in $(( $(date +%s) - started )) s"
bin=$CARGO_TARGET_DIR/release
pgrep -f "Xvfb :94 " > /dev/null || { Xvfb :94 -screen 0 1280x720x24 -noreset > "$out/xvfb94.log" 2>&1 & pids+=($!); }
sleep 1

data=$out/server
init=$("$bin/queqiao-server" init --data "$data" 2>&1)
pin=$(printf '%s\n' "$init" | grep -o 'fingerprint: [0-9a-f]\{64\}' | head -1 | cut -d' ' -f2)
[ -n "$pin" ] || finish "PHONES_FAIL server init"
password=$(head -c 16 /dev/urandom | od -An -tx1 | tr -d ' \n')
printf '%s\n' "$password" | "$bin/queqiao-server" add-user alice --data "$data" > "$out/add_user.txt" 2>&1
port=$(( 47600 + RANDOM % 300 ))
"$bin/queqiao-server" serve --listen "127.0.0.1:$port" --data "$data" --public-ip 127.0.0.1 --turn-port 0 \
    > "$out/server.txt" 2>&1 &
pids+=($!)
for _ in $(seq 50); do (exec 3<> "/dev/tcp/127.0.0.1/$port") 2> /dev/null && break; sleep 0.2; done
account="--server 127.0.0.1:$port --pin $pin --user alice --password $password"

failed=''
expect() {
    if grep -q -- "$2" "$1" 2> /dev/null; then
        echo "STEP_PASS $3"
    else
        echo "STEP_FAIL $3 (no \"$2\" in $(basename "$1"))"
        failed="$failed $4"
    fi
}
refuse() {
    if grep -q -- "$2" "$1" 2> /dev/null; then
        echo "STEP_FAIL $3 (\"$2\" in $(basename "$1"))"
        failed="$failed $4"
    else
        echo "STEP_PASS $3"
    fi
}
# A viewer test device listing the account's devices; its login says platform $2 (QUEQIAO_FORCE: test builds only;
# empty: what it was built for).
list_as() {
    local name=$1 platform=$2
    # shellcheck disable=SC2086
    QUEQIAO_FORCE=${platform:+platform:$platform} "$bin/queqiao-viewer" $account --test-device "$name" --list \
        --report "$out/list_$name.txt" > "$out/list_$name.out" 2>&1 < /dev/null
}
# What the server keeps for each device (its database, read while it runs).
stored() {
    python3 -I -c '
import sqlite3, sys
db = sqlite3.connect(sys.argv[1])
for name, platform in db.execute("SELECT name, platform FROM devices ORDER BY created"):
    print(f"stored {name}: [{platform}]")
' "$data/queqiao.db" > "$out/platforms.txt" 2>&1
}

# 1. The phones and the two without a platform log in.
list_as phone-android android
list_as phone-ios ios
list_as legacy-pc none
list_as odd-word harmonyos
for name in phone-android phone-ios legacy-pc odd-word; do
    expect "$out/list_$name.txt" "logged in as alice" "$name logs in" "login-$name"
done
stored
expect "$out/platforms.txt" "stored phone-android: \[android\]" "the server keeps android" stored-android
expect "$out/platforms.txt" "stored phone-ios: \[ios\]" "the server keeps ios" stored-ios
expect "$out/platforms.txt" "stored legacy-pc: \[\]" "a login without one keeps none" stored-none
expect "$out/platforms.txt" "stored odd-word: \[\]" "a word the server does not know is kept as none" stored-odd

# 2. The agent and its main window's device list (logged 3 s on).
# shellcheck disable=SC2086
DISPLAY=:94 "$bin/queqiao-agent" $account --test-device pc-agent --test-main-window --seconds 12 \
    --report "$out/agent.txt" > "$out/agent.out" 2>&1 < /dev/null &
agent=$!
pids+=($agent)
sleep 5

# 3. The PC's viewer lists while the agent is online.
list_as pc-viewer ''
listed=$out/list_pc-viewer.txt
expect "$listed" "device pc-agent ([^)]*): online" "the viewer lists the agent, online" viewer-agent
expect "$listed" "device legacy-pc (" "the viewer lists a device without a platform" viewer-legacy
expect "$listed" "device odd-word (" "the viewer lists a device with a word not known" viewer-odd
refuse "$listed" "device phone-android (" "the viewer leaves the Android phone out" viewer-android
refuse "$listed" "device phone-ios (" "the viewer leaves the iPhone out" viewer-ios
expect "$listed" "phones on the account, not in the device list: .*phone-android" "the phones are still on the account" viewer-phones
stored
expect "$out/platforms.txt" "stored pc-agent: \[linux\]" "the Linux agent's login says linux" stored-agent
expect "$out/platforms.txt" "stored pc-viewer: \[linux\]" "the Linux viewer's login says linux" stored-viewer
cat "$out/platforms.txt"

# 4. A phone's own list: no phone either.
list_as phone-tablet ios
expect "$out/list_phone-tablet.txt" "device pc-agent (" "a phone lists the PCs" phone-pcs
refuse "$out/list_phone-tablet.txt" "device phone-android (" "a phone lists no other phone" phone-phone

wait "$agent"
main=$(grep -o "main window: devices listed: .*" "$out/agent.txt" | head -1)
echo "${main:-no main window list}"
expect "$out/agent.txt" "main window: devices listed: .*pc-agent" "the main window lists this PC" main-this
expect "$out/agent.txt" "main window: devices listed: .*legacy-pc" "the main window lists a device without a platform" main-legacy
refuse "$out/agent.txt" "main window: devices listed: .*phone-" "the main window lists no phone" main-phones

[ -z "$failed" ] && finish PHONES_PASS
finish "PHONES_FAIL$failed"
