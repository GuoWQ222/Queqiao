#!/usr/bin/env bash
# A picture that fails to encode on the PC (fallback.rs), with the mobile core (examples/core_probe) against a
# queqiao-server of its own on 127.0.0.1 and a Linux agent on Xvfb (OpenH264, the CPU's H.264), without a phone:
# 1. A passing fault (QUEQIAO_FORCE=encode_fail:frame8, one frame of an encoder that had worked): the encoder is made
#    again and the session goes on, the pictures with it.
# 2. Nothing left (encode_fail:cpu: the first frame fails, and nothing is below the CPU's H.264): the session ends at
#    once, and the viewer is told why (the agent's notice right before its Leave), not only "the PC ended the session".
# The steps down between encoders (10-bit to 8 bits, H.265 to H.264, the GPU's to the CPU's) need a GPU's encoders:
# fallback.rs' unit tests, and Windows.
# Output in /tmp/queqiao_encode_fallback_probe. Prints ENCODE_FALLBACK_PASS, or ENCODE_FALLBACK_FAIL <why>.
set -u
cd "$(dirname "$0")/.." || exit 1
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$PWD/target}
out=/tmp/queqiao_encode_fallback_probe
rm -rf "$out"; mkdir -p "$out"
export XDG_CONFIG_HOME=$out/config XDG_STATE_HOME=$out/state XDG_RUNTIME_DIR=$out/run
mkdir -p "$XDG_CONFIG_HOME" "$XDG_STATE_HOME"; mkdir -m 700 "$XDG_RUNTIME_DIR"
{ nice -n 10 cargo build -q --release --features queqiao-agent/test-switches -p queqiao-server -p queqiao-agent \
    && nice -n 10 cargo build -q --release -p queqiao-mobile --example core_probe; } > "$out/build.log" 2>&1 || { grep -E "^error" -A6 "$out/build.log" | head -30; echo ENCODE_FALLBACK_FAIL build; exit 0; }
bin=$CARGO_TARGET_DIR/release
pids=()
finish() { kill "${pids[@]}" 2> /dev/null; echo "$1"; exit 0; }
pgrep -f "Xvfb :93 " > /dev/null || { Xvfb :93 -screen 0 1280x720x24 -noreset > "$out/xvfb93.log" 2>&1 & pids+=($!); }
sleep 1
DISPLAY=:93 xclock -update 1 -geometry 300x300+100+100 > /dev/null 2>&1 &
pids+=($!)
data=$out/server
init=$("$bin/queqiao-server" init --data "$data" 2>&1)
pin=$(printf '%s\n' "$init" | grep -o 'fingerprint: [0-9a-f]\{64\}' | head -1 | cut -d' ' -f2)
[ -n "$pin" ] || finish "ENCODE_FALLBACK_FAIL server init"
password=$(head -c 16 /dev/urandom | od -An -tx1 | tr -d ' \n')
printf '%s\n' "$password" | "$bin/queqiao-server" add-user tester --data "$data" > /dev/null 2>&1
port=$(( 47600 + RANDOM % 300 ))
"$bin/queqiao-server" serve --listen "127.0.0.1:$port" --data "$data" --public-ip 127.0.0.1 --turn-port 0 \
    > "$out/server.txt" 2>&1 &
pids+=($!)
for _ in $(seq 50); do (exec 3<> "/dev/tcp/127.0.0.1/$port") 2> /dev/null && break; sleep 0.2; done
agent() { # agent <device> <test switches> <name of its files>
    DISPLAY=:93 QUEQIAO_FORCE=$2 "$bin/queqiao-agent" --server "127.0.0.1:$port" --pin "$pin" --user tester \
        --password "$password" --test-device "$1" --sessions 1 --seconds 120 --report "$out/$3_report.txt" \
        > "$out/$3.txt" 2>&1 &
    pids+=($!)
}
probe() { # probe <device> <seconds> <output>
    mkdir -p "$out/phone_$1"
    "$bin/examples/core_probe" "$out/phone_$1" "127.0.0.1:$port" "$pin" tester "$password" "$1" "$2" > "$out/$3" 2>&1
}
report() { # report <name>: waits for the agent's report (it holds a viewer that went without a word about a minute)
    for _ in $(seq 240); do [ -s "$out/$1_report.txt" ] && return 0; sleep 0.5; done
    return 1
}

# 1. A passing fault: made again, the session goes on.
agent probe-flaky encode_fail:frame8 agent_flaky
sleep 3
probe probe-flaky 20 probe_flaky.txt
report agent_flaky || finish "ENCODE_FALLBACK_FAIL 1: no report from the agent"
grep -E "failed to encode|made again|the session ended" "$out/agent_flaky_report.txt" | head -4
grep -q "failed to encode (failed by the test switch encode_fail)" "$out/agent_flaky_report.txt" \
    || finish "ENCODE_FALLBACK_FAIL 1: the forced failure did not happen"
grep -q "the encoder made again" "$out/agent_flaky_report.txt" || finish "ENCODE_FALLBACK_FAIL 1: not made again"
grep -q "the session ended:" "$out/agent_flaky_report.txt" && finish "ENCODE_FALLBACK_FAIL 1: the session ended"
grep -q '"why":"the PC ended the session' "$out/probe_flaky.txt" && finish "ENCODE_FALLBACK_FAIL 1: the PC ended the session"
seconds=$(grep -o '^[0-9]* seconds of figures with a round trip' "$out/probe_flaky.txt" | cut -d' ' -f1)
echo "1. made again after a failed frame; ${seconds:-0} s of pictures in the probe's 20"
[ "${seconds:-0}" -ge 15 ] || finish "ENCODE_FALLBACK_FAIL 1: pictures stopped"

# 2. Nothing left: the session ends, and the viewer is told why.
agent probe-broken encode_fail:cpu agent_broken
sleep 3
probe probe-broken 20 probe_broken.txt
ended=$(grep -m1 '"state":"ended"' "$out/probe_broken.txt" | cut -c1-300)
echo "2. $ended"
case $ended in
    *"the PC ended the session: encode: failed by the test switch encode_fail"*) ;;
    *) finish "ENCODE_FALLBACK_FAIL 2: the viewer was not told why: ${ended:-no ended event}" ;;
esac
report agent_broken || finish "ENCODE_FALLBACK_FAIL 2: no report from the agent"
grep -E "the session ended" "$out/agent_broken_report.txt" | head -2
finish ENCODE_FALLBACK_PASS
