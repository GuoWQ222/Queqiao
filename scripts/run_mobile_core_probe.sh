#!/usr/bin/env bash
# The mobile core (crates/queqiao-mobile) against a queqiao-server of its own on 127.0.0.1 and the Linux agent on
# Xvfb :93, without a phone: examples/core_probe logs in as the apps do, connects, counts frames, sends input. Checks
# the agent's report (frames sent, input received) too. Last, the account's connection ended while the app is idle
# (the server started again, as Android ends a backgrounded app's connections): the core logs in again by itself and
# connects (2026-12-02: it said "not logged in" until the app was started again). Then the server with a relay of its
# own (STUN/TURN on 127.0.0.1, probe-relay): during a session the core turns "always through a relay server" on as the
# app's Network page does; the path must become relayed and the pictures go on (2026-12-02: on phones the picture froze
# and the path stayed direct). The first session also turns the phone's microphone on (where PulseAudio is): a program
# records from the agent's virtual microphone, so the core records, and the agent must hear the probe's tone there.
# Output in /tmp/queqiao_core_probe.
# Prints CORE_PROBE_PASS ... and MOBILE_CORE_PASS, or MOBILE_CORE_FAIL <why>.
set -u
cd "$(dirname "$0")/.." || exit 1
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$PWD/target}
out=/tmp/queqiao_core_probe
rm -rf "$out"; mkdir -p "$out"
export XDG_CONFIG_HOME=$out/config XDG_STATE_HOME=$out/state XDG_RUNTIME_DIR=$out/run
mkdir -p "$XDG_CONFIG_HOME" "$XDG_STATE_HOME"; mkdir -m 700 "$XDG_RUNTIME_DIR"
# Two builds: with --example cargo builds the example alone, not the programs.
{ nice -n 10 cargo build -q --release --features queqiao-agent/test-switches -p queqiao-server -p queqiao-agent \
    && nice -n 10 cargo build -q --release -p queqiao-mobile --example core_probe; } > "$out/build.log" 2>&1 || { grep -E "^error" -A6 "$out/build.log" | head -30; echo MOBILE_CORE_FAIL build; exit 0; }
bin=$CARGO_TARGET_DIR/release
pids=()
pulse_started=''
finish() {
    kill "${pids[@]}" 2> /dev/null
    [ -n "$pulse_started" ] && pulseaudio --kill 2> /dev/null
    echo "$1"
    exit 0
}
pgrep -f "Xvfb :93 " > /dev/null || { Xvfb :93 -screen 0 1280x720x24 -noreset > "$out/xvfb.log" 2>&1 & pids+=($!); }
sleep 1
DISPLAY=:93 xclock -update 1 -geometry 300x300+100+100 > /dev/null 2>&1 &
pids+=($!)
data=$out/server
init=$("$bin/queqiao-server" init --data "$data" 2>&1)
pin=$(printf '%s\n' "$init" | grep -o 'fingerprint: [0-9a-f]\{64\}' | head -1 | cut -d' ' -f2)
[ -n "$pin" ] || finish "MOBILE_CORE_FAIL server init"
password=$(head -c 16 /dev/urandom | od -An -tx1 | tr -d ' \n')
printf '%s\n' "$password" | "$bin/queqiao-server" add-user tester --data "$data" > /dev/null 2>&1
port=$(( 47600 + RANDOM % 300 ))
# No relay until the last part (the relay switch).
turn_args=(--turn-port 0)
serve() {
    "$bin/queqiao-server" serve --listen "127.0.0.1:$port" --data "$data" --public-ip 127.0.0.1 "${turn_args[@]}" \
        >> "$out/server.txt" 2>&1 &
    server=$!
    pids+=($server)
    for _ in $(seq 50); do (exec 3<> "/dev/tcp/127.0.0.1/$port") 2> /dev/null && break; sleep 0.2; done
}
serve
device=$(cat /proc/sys/kernel/hostname)
# Files both ways: the agent saves what comes into its own download folder (user-dirs.dirs), the probe fetches a file of
# the agent's machine into a folder of its own; both copies compared after the run.
printf 'XDG_DOWNLOAD_DIR="%s"\n' "$out/agent_dl" > "$XDG_CONFIG_HOME/user-dirs.dirs"
mkdir -p "$out/pc_share" "$out/probe_received"
head -c 3000000 /dev/urandom > "$out/phone_upload.bin"
head -c 2000000 /dev/urandom > "$out/pc_share/report.bin"
# The phone's microphone: PulseAudio (of this run's own runtime folder) with the agent's virtual microphone made first
# (its null sink, as the agent makes it) and a program recording from it, as a call there would: the core records only
# while one does. The agent's --mic-check listens there for the probe's tone. Left out without PulseAudio.
mic_args=()
mic_env=()
if command -v pulseaudio > /dev/null && command -v parecord > /dev/null; then
    pulseaudio --check 2> /dev/null || { pulseaudio --start --exit-idle-time=-1 --log-target=file:"$out/pulse.log" 2> /dev/null && pulse_started=1; }
    pactl list short sinks 2> /dev/null | grep -q "	queqiao_microphone	" \
        || pactl load-module module-null-sink sink_name=queqiao_microphone sink_properties=device.description=Queqiao-microphone > /dev/null
    parecord --device=queqiao_microphone.monitor --raw /dev/null > /dev/null 2>&1 &
    pids+=($!)
    mic_args=(--mic-check)
    mic_env=(QQ_PROBE_MIC=1)
else
    echo "microphone: left out (no PulseAudio here)"
fi
DISPLAY=:93 "$bin/queqiao-agent" --server "127.0.0.1:$port" --pin "$pin" --user tester --password "$password" \
    --sessions 1 --seconds 90 --report "$out/agent_report.txt" "${mic_args[@]}" > "$out/agent.txt" 2>&1 &
agent=$!
pids+=($agent)
sleep 3
# A terminal under the pointer, over the agent's main window (the probe clicks the middle of the screen; no window manager:
# the keys go to the window under the pointer), writing what is typed into typed.txt: the typed text must arrive as
# characters.
DISPLAY=:93 LANG=C.UTF-8 LC_ALL=C.UTF-8 xterm -u8 -geometry 80x12+340+260 -e sh -c "stty -echo; cat > $out/typed.txt" > /dev/null 2>&1 &
pids+=($!)
sleep 1
# The probe's own folder: its device key apart from the agent's.
probe_folder=$out/probe
mkdir -p "$probe_folder"
env "${mic_env[@]}" QQ_PROBE_SEND=$out/phone_upload.bin QQ_PROBE_FETCH=$out/pc_share/report.bin QQ_PROBE_RECEIVED=$out/probe_received \
    "$bin/examples/core_probe" "$probe_folder" "127.0.0.1:$port" "$pin" tester "$password" "$device" "${SECONDS_RUN:-14}" \
    > "$out/probe.txt" 2>&1
for _ in $(seq 40); do [ -s "$out/agent_report.txt" ] && break; sleep 0.5; done
grep -v '^event: ' "$out/probe.txt" | tail -5
grep '^event: ' "$out/probe.txt" | cut -c1-160 | head -12
cat "$out/agent_report.txt" 2> /dev/null | head -20
grep -q CORE_PROBE_PASS "$out/probe.txt" || finish "MOBILE_CORE_FAIL probe"
# The phone's file arrived whole in the agent's download folder, the PC's file in the phone's folder.
cmp -s "$out/phone_upload.bin" "$out/agent_dl/Queqiao/phone_upload.bin" || finish "MOBILE_CORE_FAIL the phone's file did not arrive whole: $(ls -l "$out/agent_dl/Queqiao" 2>&1 | tail -3)"
cmp -s "$out/pc_share/report.bin" "$out/probe_received/report.bin" || finish "MOBILE_CORE_FAIL the fetched file did not arrive whole: $(ls -l "$out/probe_received" 2>&1 | tail -3)"
grep '^files: ' "$out/probe.txt"
# The phone's microphone: recorded by the core while a program there recorded, heard there as the probe's tone.
if [ ${#mic_args[@]} -gt 0 ]; then
    grep '^microphone: ' "$out/probe.txt"
    grep 'microphone' "$out/agent_report.txt" | head -6
    grep -q "microphone check: PASS" "$out/agent_report.txt" || finish "MOBILE_CORE_FAIL the phone's microphone was not heard on that PC's virtual microphone"
fi
# The app left the screen halfway: the agent made no pictures meanwhile (its report says so).
grep -q "the viewer's app left its screen 1 times" "$out/agent_report.txt" || finish "MOBILE_CORE_FAIL the agent did not pause"

inputs=$(grep -o 'input: [0-9]* events' "$out/agent_report.txt" | head -1 | cut -d' ' -f2)
[ "${inputs:-0}" -ge 7 ] || finish "MOBILE_CORE_FAIL the agent received ${inputs:-no} input events (7 sent)"
grep -q "input: [0-9]* events, 0 refused" "$out/agent_report.txt" || finish "MOBILE_CORE_FAIL the agent refused input: $(grep -o "input: .*" "$out/agent_report.txt")"
# "typed", then Chinese (zhong wen) and e-acute in UTF-8 (the script stays ASCII).
expected=$(printf 'typed \344\270\255\346\226\207 \303\251')
grep -qF "$expected" "$out/typed.txt" 2> /dev/null || finish "MOBILE_CORE_FAIL typed text not received as characters: $(od -c "$out/typed.txt" 2> /dev/null | head -3)"

# Helping another account's PC: a second user's agent (its own test device) lets the code alone in; the probe, still
# the first user, asks with its help ID and code (as the phone's Help someone).
printf '%s\n' "$password" | "$bin/queqiao-server" add-user helped --data "$data" > /dev/null 2>&1
DISPLAY=:93 "$bin/queqiao-agent" --server "127.0.0.1:$port" --pin "$pin" --user helped --password "$password" \
    --test-device probe-helped --help-mode code --fixed-help-code 482915 --help-id-file "$out/help_id.txt" \
    --sessions 1 --seconds 60 --report "$out/agent_help_report.txt" > "$out/agent_help.txt" 2>&1 &
pids+=($!)
for _ in $(seq 60); do [ -s "$out/help_id.txt" ] && break; sleep 0.5; done
help_id=$(tr -d ' \r\n' < "$out/help_id.txt" 2> /dev/null)
[ -n "$help_id" ] || finish "MOBILE_CORE_FAIL help: the agent gave no help ID"
"$bin/examples/core_probe" "$probe_folder" "127.0.0.1:$port" "$pin" tester "$password" "help:$help_id:482915" 6 \
    > "$out/probe_help.txt" 2>&1
grep -v '^event: ' "$out/probe_help.txt" | tail -3
grep -q CORE_PROBE_PASS "$out/probe_help.txt" || finish "MOBILE_CORE_FAIL help session"

# The account's connection ended while the app is idle: once the probe lists a fresh agent, the server starts again
# (every connection ends); the core must log in again by itself, list the device again and connect.
DISPLAY=:93 "$bin/queqiao-agent" --server "127.0.0.1:$port" --pin "$pin" --user tester --password "$password" \
    --test-device probe-drop --sessions 1 --seconds 120 --report "$out/agent_drop_report.txt" > "$out/agent_drop.txt" 2>&1 &
pids+=($!)
sleep 3
QQ_PROBE_DROP=$out/drop_ready "$bin/examples/core_probe" "$probe_folder" "127.0.0.1:$port" "$pin" tester "$password" \
    probe-drop "${SECONDS_RUN:-14}" > "$out/probe_drop.txt" 2>&1 &
probe=$!
pids+=($probe)
for _ in $(seq 80); do [ -s "$out/drop_ready" ] && break; sleep 0.5; done
[ -s "$out/drop_ready" ] || finish "MOBILE_CORE_FAIL drop: the device was not listed before the drop"
kill "$server"
wait "$server" 2> /dev/null
sleep 1
serve
wait "$probe"
grep -v '^event: ' "$out/probe_drop.txt" | tail -3
grep -q "logged in again by itself" "$out/probe_drop.txt" || finish "MOBILE_CORE_FAIL drop: not logged in again by itself"
grep -q CORE_PROBE_PASS "$out/probe_drop.txt" || finish "MOBILE_CORE_FAIL drop: no session after logging in again"

# "Always through a relay server" turned on during a session: the server started again with a relay of its own, a fresh
# agent, the switch once the pictures come.
kill "$server"
wait "$server" 2> /dev/null
turn_args=(--turn-port $(( 47900 + RANDOM % 50 )) --relay-name probe-relay)
serve
DISPLAY=:93 "$bin/queqiao-agent" --server "127.0.0.1:$port" --pin "$pin" --user tester --password "$password" \
    --test-device probe-relay --sessions 1 --seconds 120 --report "$out/agent_relay_report.txt" > "$out/agent_relay.txt" 2>&1 &
pids+=($!)
sleep 3
QQ_PROBE_RELAY=1 "$bin/examples/core_probe" "$probe_folder" "127.0.0.1:$port" "$pin" tester "$password" probe-relay \
    "${SECONDS_RUN:-14}" > "$out/probe_relay.txt" 2>&1
grep -v '^event: ' "$out/probe_relay.txt" | tail -3
grep '^event: .*"path"' "$out/probe_relay.txt" | cut -c1-200
grep -q CORE_PROBE_PASS "$out/probe_relay.txt" || finish "MOBILE_CORE_FAIL relay switch"
finish MOBILE_CORE_PASS
