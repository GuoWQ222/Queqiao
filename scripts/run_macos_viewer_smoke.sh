#!/bin/bash
# The macOS viewer on a Mac (a CI runner's logged-in desktop): a queqiao-server of its own on 127.0.0.1 with one user,
# a stand-in PC on the account (queqiao-mobile's examples/test_agent: a moving test picture, no capture, so no screen
# recording permission is needed), and the viewer connecting to it by name, twice: with Metal, then with the CPU
# presenter (QUEQIAO_PRESENTER=cpu). Each run must show pictures, take a picture of its session window
# (viewer_session.bmp: the test picture, not black), and end by itself after its seconds; the viewer's main thread
# runs AppKit (run_main_loop), its session window and bar are AppKit windows. In each, the bar kept out (--figures),
# its "Control center" clicked as the mouse does: the control center (a native menu) must open, be pictured
# (viewer_panel_column.bmp, then viewer_panel.bmp with the Picture group by itself) and close again. Then "Actual size (1:1)" twice (Metal,
# then the CPU): the viewer's --actual-size-test makes its window smaller than the test picture, shows the picture at
# its own size (cropped, scroll bars along the bottom and the right), drags the bottom bar's thumb and clicks its
# track as the mouse does (the part shown moves, nothing goes to the stand-in PC), then fits the picture again; its
# report must end that test with PASS, and its pictures of the window (viewer_actual_size.bmp, then
# viewer_actual_size_scrolled.bmp) must show the bars in their colours along the bottom and down the right. Pictures
# and logs go to OUT (default /tmp/macos_results/viewer).
# Needs (release builds): queqiao-server, the test agent (cargo build --release -p queqiao-mobile --example
# test_agent), the viewer with its test switches (cargo build --release -p queqiao-viewer --features test-switches).
# Prints MACOS_VIEWER_SMOKE_PASS or MACOS_VIEWER_SMOKE_FAIL <why>.
set -u
cd "$(dirname "$0")/.." || exit 1
out=${OUT:-/tmp/macos_results/viewer}
bin=${CARGO_TARGET_DIR:-target}/release
rm -rf "$out"; mkdir -p "$out"
pids=()
finish() { [ ${#pids[@]} -gt 0 ] && kill "${pids[@]}" 2> /dev/null; echo "$1"; exit 0; }
for program in queqiao-server queqiao-viewer examples/test_agent; do
    [ -x "$bin/$program" ] || finish "MACOS_VIEWER_SMOKE_FAIL no $program in $bin"
done
data=$out/server
init=$("$bin/queqiao-server" init --data "$data" 2>&1)
pin=$(printf '%s\n' "$init" | grep -o 'fingerprint: [0-9a-f]\{64\}' | head -1 | cut -d' ' -f2)
[ -n "$pin" ] || { echo "$init"; finish "MACOS_VIEWER_SMOKE_FAIL server init"; }
password=$(head -c 16 /dev/urandom | od -An -tx1 | tr -d ' \n')
printf '%s\n' "$password" | "$bin/queqiao-server" add-user tester --data "$data" > "$out/add_user.txt" 2>&1
port=$(( 47900 + RANDOM % 300 ))
"$bin/queqiao-server" serve --listen "127.0.0.1:$port" --data "$data" --public-ip 127.0.0.1 --turn-port 0 \
    > "$out/server.txt" 2>&1 &
pids+=($!)
for _ in $(seq 50); do nc -z 127.0.0.1 "$port" 2> /dev/null && break; sleep 0.2; done

# Whether a bitmap file (32-bit, as save_screen_picture writes) shows the picture, not black: more than a few colours
# in the middle half of the window (its title bar left out: its text alone has many, which hid a black Metal picture
# on a Mac with macOS 27 on 2026-12-06).
not_flat() {
    python3 - "$1" << 'EOF'
import struct, sys
data = open(sys.argv[1], "rb").read()
offset = struct.unpack_from("<I", data, 10)[0]
width, height = struct.unpack_from("<ii", data, 18)
height = abs(height)
seen = set()
for y in range(height // 4, height * 3 // 4, 7):
    for x in range(width // 4, width * 3 // 4, 7):
        i = offset + (y * width + x) * 4
        seen.add(data[i:i + 3])
sys.exit(0 if len(seen) > 8 else 1)
EOF
}

# Whether a picture of the session window (as above) shows the scroll bars: the track's colour along the bottom rows
# and down the right columns, a thumb's in the bottom rows (queqiao_display::SCROLL_BAR_*; a little off allowed for
# the window server's colour matching).
bars_shown() {
    python3 - "$1" << 'EOF'
import struct, sys
data = open(sys.argv[1], "rb").read()
offset = struct.unpack_from("<I", data, 10)[0]
width, height = struct.unpack_from("<ii", data, 18)
def near(x, y, colours):
    # y from the bottom (the rows are stored bottom up), 32-bit blue, green, red, unused.
    at = offset + (y * width + x) * 4
    blue, green, red = data[at], data[at + 1], data[at + 2]
    return any(all(abs(a - b) <= 30 for a, b in zip((red, green, blue), c.to_bytes(3, "big"))) for c in colours)
TRACK = [0x161B33]
THUMBS = [0x70789E, 0xA9B1D6, 0xEEF0FA]
rows = range(min(height, 64))
middle = range(width // 4, width * 3 // 4)
along_bottom = any(sum(near(x, y, TRACK) for x in middle) > len(middle) // 4 for y in rows)
thumb = any(near(x, y, THUMBS) for y in rows for x in range(width // 8, width * 7 // 8, 2))
down_right = any(
    sum(near(x, y, TRACK) for y in range(height // 3, height * 2 // 3)) > height // 12
    for x in range(max(0, width - 64), width)
)
print(f"scroll bars in {sys.argv[1].split('/')[-1]}: along the bottom {along_bottom}, a thumb {thumb}, "
      f"down the right {down_right} ({width}x{height})")
sys.exit(0 if along_bottom and thumb and down_right else 1)
EOF
}

# One run: the stand-in PC on the account for 40 s, the viewer connects to it and shows it for `seconds` (15). Each
# program has a home folder of its own, as two PCs would: on macOS the files (the device's identity, the saved login)
# are in ~/Library/Application Support/Queqiao whatever the test agent's folder argument says, and the two programs
# seal them with different keys (the viewer's test build its key file, the test agent the login keychain's key), so in
# one folder one could not open what the other sealed ("sealed with another key"). With `actual_test` set, the viewer
# runs its actual size test instead of taking its pictures of the session.
actual_test=
seconds=15
run() {
    local name=$1; shift
    local dir=$out/$name
    local test_args=(--ui-pictures "$dir" --figures)
    [ -n "$actual_test" ] && test_args=(--actual-size-test "$dir")
    mkdir -p "$dir" "$dir/agent_home" "$dir/viewer_home"
    HOME="$dir/agent_home" "$bin/examples/test_agent" "$dir/agent" "127.0.0.1:$port" "$pin" tester "$password" \
        "mac-test-$name" 40 "$dir/agent_report.txt" > "$dir/agent.txt" 2>&1 &
    local agent=$!
    pids+=($agent)
    sleep 3
    env HOME="$dir/viewer_home" "$@" "$bin/queqiao-viewer" --server "127.0.0.1:$port" --pin "$pin" --user tester \
        --password "$password" \
        --device "mac-test-$name" --seconds "$seconds" --report "$dir/viewer_report.txt" "${test_args[@]}" \
        > "$dir/viewer.txt" 2>&1 &
    local viewer=$!
    # The viewer ends by itself; one that hangs (its main thread, its windows) fails the run.
    for _ in $(seq 90); do kill -0 "$viewer" 2> /dev/null || break; sleep 1; done
    if kill -0 "$viewer" 2> /dev/null; then
        kill "$viewer"; finish "MACOS_VIEWER_SMOKE_FAIL $name: the viewer did not end by itself"
    fi
    wait "$viewer"; local code=$?
    kill "$agent" 2> /dev/null
    cat "$dir/viewer_report.txt" 2> /dev/null
    tail -n 20 "$dir/viewer.txt" 2> /dev/null
    grep -q '^RESULT PASS' "$dir/viewer_report.txt" 2> /dev/null \
        || finish "MACOS_VIEWER_SMOKE_FAIL $name: the viewer's result (exit $code)"
    [ -n "$actual_test" ] && return
    [ -s "$dir/viewer_session.bmp" ] || finish "MACOS_VIEWER_SMOKE_FAIL $name: no picture of the session window"
    not_flat "$dir/viewer_session.bmp" || finish "MACOS_VIEWER_SMOKE_FAIL $name: the session window shows no picture"
    grep -q '^control center open after the click: true' "$dir/viewer_report.txt" \
        || finish "MACOS_VIEWER_SMOKE_FAIL $name: the control center did not open from the bar"
    grep -q '^control center picture: /' "$dir/viewer_report.txt" \
        || finish "MACOS_VIEWER_SMOKE_FAIL $name: no picture of the control center"
    grep -q '^control center closed: true' "$dir/viewer_report.txt" \
        || finish "MACOS_VIEWER_SMOKE_FAIL $name: the control center did not close"
}

run metal QUEQIAO_PRESENTER=metal
grep -q '^present: Metal' "$out/metal/viewer_report.txt" \
    || echo "note: Metal was not used on this runner ($(grep '^present:' "$out/metal/viewer_report.txt"))"
run cpu QUEQIAO_PRESENTER=cpu
grep -q '^present: CPU' "$out/cpu/viewer_report.txt" || finish "MACOS_VIEWER_SMOKE_FAIL cpu: not the CPU presenter"

# "Actual size (1:1)" as the person uses it (see the top), with each presenter.
actual() {
    local name=$1; shift
    actual_test=1
    seconds=25
    run "$name" "$@"
    actual_test=
    seconds=15
    grep -q '^actual size test: .*: PASS$' "$out/$name/viewer_report.txt" \
        || finish "MACOS_VIEWER_SMOKE_FAIL $name: the actual size test did not pass"
    for picture in viewer_actual_size.bmp viewer_actual_size_scrolled.bmp; do
        [ -s "$out/$name/$picture" ] || finish "MACOS_VIEWER_SMOKE_FAIL $name: no $picture"
        bars_shown "$out/$name/$picture" || finish "MACOS_VIEWER_SMOKE_FAIL $name: no scroll bars in $picture"
    done
}
actual actual_metal QUEQIAO_PRESENTER=metal
actual actual_cpu QUEQIAO_PRESENTER=cpu
grep -q '^present: CPU' "$out/actual_cpu/viewer_report.txt" \
    || finish "MACOS_VIEWER_SMOKE_FAIL actual_cpu: not the CPU presenter"
finish MACOS_VIEWER_SMOKE_PASS
