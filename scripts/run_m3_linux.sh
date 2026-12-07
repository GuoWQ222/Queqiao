#!/usr/bin/env bash
# M3 on Linux (docs/LINUX.md step 5): the Linux agent and viewer with an account, through a queqiao-server of their
# own on 127.0.0.1, as scripts\run_m4_local.ps1 does on Windows: the server made (init, a user), the agent logged in and
# online, the viewer logged in and connected to it by name (--device), with the input test. Sessions (SESSIONS, default
# "direct allowed declined ui"): direct (the clipboard both ways too; the session bar and card of figures, pictured with
# the bar out and tucked away, its Control center button clicked (it opens, then closes); the file transfer window's test
# (--browse-test: that PC's folder listed, a file fetched, one sent there, a folder made, renamed, counted and deleted
# there); a command line on the agent in a terminal window here, detached and shown again: --terminal-test; a port
# mapping to a web server on the agent's side, a page fetched through it: --tunnel-test; that PC's resolution changed
# to 1280x720 and back: --display-mode-test; a stroke drawn on the agent's screen, pictured on both sides, cleared:
# --annotate-test), allowed (the agent asks the person, who allows:
# the consent prompt answered by the test; pictures of the banner and the prompt), declined (who declines: neither side passes, both must say so), ui (the
# viewer through its login form and device list as a person would, filled and pressed by the program, with pictures of
# both: login.bmp and devices.bmp). Then the session's forms no session opens by itself (the transfer list, the
# password form), by examples/linux_forms_probe, with pictures (transfers.bmp, password.bmp). main: the agent alone,
# its main window's pages pictured (main_devices.bmp ...). h265: the viewer asks for H.265 (NVENC on the agent, NVDEC
# on the viewer). h265_10: H.265 10-bit (4:2:0) asked for. h265_444: 4:4:4 10-bit asked for. av1: the viewer leaves the
# codec to the agent (Automatic, the default), which makes AV1 (NVENC API 12) as both can; av1_api11: the same with the
# agent kept on NVENC API 11.1 (an older driver), which falls back to H.265 (Automatic: AV1, then H.265, then H.264);
# h264: the viewer asks for H.264 (Automatic no longer gives it here). panel: the control center pictured with Screen
# and its "Other resolutions" open (panel/viewer_panel.bmp). panel_network: with its Network group open (the relay
# switch and the relay servers). relay_switch: the Network group's choices during the session (--relay-test): always
# through a relay on (the path relayed), the relay server chosen (relayed through it), both back (direct again), each
# an ICE restart inside the session. For these two the server has a relay of its own (STUN/TURN on 127.0.0.1, named
# m3-relay); the other sessions of the same run then have it too. update_copy: the agent's update feed out of reach,
# it takes the account server's copy of the signed manifests (the repository's update/) and checks it. The H.264,
# H.265 and AV1 sessions
# check colours: windows of five colours on the agent's screen must show in the viewer's picture as on the screen
# (a channel swapped, or a wrong 10-bit packing, shows there).
# move_viewer, move_agent: the viewer's or the agent's network changes 6 s in (QUEQIAO_FORCE=move): the session goes on
# through an ICE restart, both sides say so. account_drop: the viewer's server connection is lost at 4 s and made again,
# its network changes at 9 s. After the sessions the server's anonymous path counts (path-stats) must hold them.
# The agent's screen is Xvfb :91 with a clock and `top` (so the picture changes); the viewer's window is on Xvfb :92.
# Everything the programs keep (the device's key, the saved logins, the single-instance lock) goes into the test's own
# folder (XDG_CONFIG_HOME, XDG_STATE_HOME, XDG_RUNTIME_DIR), never the person's ~/.config/queqiao.
# Prints each session's reports and M3_LINUX_PASS or M3_LINUX_FAIL <why>. Needs Xvfb, xclock, xterm.
# Usage: scripts/run_m3_linux.sh (from anywhere; CARGO_TARGET_DIR, SECONDS_RUN and SESSIONS from the environment).
set -u
cd "$(dirname "$0")/.." || exit 1
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$PWD/target}
seconds=${SECONDS_RUN:-20}
sessions=${SESSIONS:-direct allowed declined locked locked_open flood ui main window h264 h265 h265_10 h265_444 av1 av1_api11}
out=/tmp/queqiao_m3
rm -rf "$out"; mkdir -p "$out"
export XDG_CONFIG_HOME=$out/config XDG_STATE_HOME=$out/state XDG_RUNTIME_DIR=$out/run
mkdir -p "$XDG_CONFIG_HOME" "$XDG_STATE_HOME"
mkdir -m 700 "$XDG_RUNTIME_DIR"
started=$(date +%s)
nice -n 10 cargo build -q --release --features queqiao-agent/test-switches,queqiao-viewer/test-switches \
    -p queqiao-agent -p queqiao-viewer -p queqiao-server > "$out/build.log" 2>&1 \
    && nice -n 10 cargo build -q --release -p queqiao-display --example linux_forms_probe >> "$out/build.log" 2>&1
code=$?
echo "build exit $code in $(( $(date +%s) - started )) s"
if [ "$code" -ne 0 ]; then grep -E "^error" -A6 "$out/build.log" | head -30; echo M3_LINUX_FAIL build; exit 0; fi
bin=$CARGO_TARGET_DIR/release
for display in 91 92; do
    pgrep -f "Xvfb :$display " > /dev/null || { Xvfb ":$display" -screen 0 1920x1080x24 -noreset > "$out/xvfb$display.log" 2>&1 & }
done
sleep 1
# A second resolution for the agent's screen (Xvfb has one until another is added): the direct session's viewer
# switches that PC to it and back (--display-mode-test).
DISPLAY=:91 xrandr --newmode 1280x720_m3 74.50 1280 1344 1472 1664 720 723 728 748 -hsync +vsync 2> /dev/null
DISPLAY=:91 xrandr --addmode screen 1280x720_m3 2> /dev/null
DISPLAY=:91 xclock -update 1 -geometry 300x300+100+100 > /dev/null 2>&1 &
clock=$!
DISPLAY=:91 xterm -geometry 100x30+500+100 -e "top -d 0.5" > /dev/null 2>&1 &
term=$!
# Five colours for the colour check (centres sampled; xterms of 30x10 characters, no text).
colours=()
for spec in "#ff0000 100" "#00ff00 400" "#0000ff 700" "#808080 1000" "#c86432 1300"; do
    set -- $spec
    DISPLAY=:91 xterm -bg "$1" -fg "$1" -geometry "30x10+$2+700" -e "sleep 100000" > /dev/null 2>&1 &
    colours+=($!)
done

# The server: a new data folder, its certificate's fingerprint (pinned by the clients) and one user.
data=$out/server
init=$("$bin/queqiao-server" init --data "$data" 2>&1)
pin=$(printf '%s\n' "$init" | grep -o 'fingerprint: [0-9a-f]\{64\}' | head -1 | cut -d' ' -f2)
if [ -z "$pin" ]; then echo "$init"; echo M3_LINUX_FAIL server-init; kill "$clock" "$term" "${colours[@]}" 2> /dev/null; exit 0; fi
password=$(head -c 16 /dev/urandom | od -An -tx1 | tr -d ' \n')
printf '%s\n' "$password" | "$bin/queqiao-server" add-user alice --data "$data" > "$out/add_user.txt" 2>&1
port=$(( 47600 + RANDOM % 300 ))
listen=127.0.0.1:$port
# A relay of its own only for the sessions that need one (see above); without them the server has none, as before.
turn_args=(--turn-port 0)
direct_by=ice
case " $sessions " in
    *" relay_switch "* | *" panel_network "*) turn_args=(--turn-port $(( 47900 + RANDOM % 50 )) --relay-name m3-relay)
        # Its STUN answers tell each side's NAT: punching may then find the direct path before ICE does.
        direct_by='ice|punch' ;;
esac
"$bin/queqiao-server" serve --listen "$listen" --data "$data" --public-ip 127.0.0.1 "${turn_args[@]}" \
    > "$out/server.txt" 2>&1 &
server=$!
up=''
for _ in $(seq 50); do
    if (exec 3<> "/dev/tcp/127.0.0.1/$port") 2> /dev/null; then up=yes; break; fi
    sleep 0.2
done
if [ -z "$up" ]; then cat "$out/server.txt"; echo M3_LINUX_FAIL server; kill "$server" "$clock" "$term" "${colours[@]}" 2> /dev/null; exit 0; fi
device=$(cat /proc/sys/kernel/hostname)
account="--server $listen --pin $pin --user alice --password $password"
why=''
# "That PC's" folder for the file transfer window's test (direct session): down.txt to fetch, up.txt arrives.
browse_remote=$out/browse_remote
rm -rf "$browse_remote" && mkdir -p "$browse_remote" && printf 'queqiao browse test: down' > "$browse_remote/down.txt"
# The web server the port mapping test reaches (loopback only), serving the browse folder.
tunnel_port=47391
python3 -m http.server "$tunnel_port" --bind 127.0.0.1 --directory "$browse_remote" > "$out/http.txt" 2>&1 &
web=$!
for label in $sessions; do
    agent_env=''
    case $label in
        direct) agent_extra='--clipboard-test --dry-run-commands'; viewer_extra="--clipboard-test --command lock --figures --ui-pictures $out --terminal-test --browse-test $browse_remote --tunnel-test $tunnel_port --display-mode-test 1280x720 --annotate-test";
                agent_expects='test text from the other side received: yes'; viewer_expects='test text from the other side received: yes'; both_pass=yes ;;
        # The control center pictured with Screen and its "Other resolutions" open (that PC's sizes).
        panel) agent_extra=''; viewer_extra="--figures --ui-pictures $out/$label --ui-panel-resolutions";
               agent_expects=''; viewer_expects='control center picture:'; both_pass=yes ;;
        # The same with Super Screen's "Other scaling rates" open.
        panel_scales) agent_extra=''; viewer_extra="--figures --ui-pictures $out/$label --ui-panel-scales";
               agent_expects=''; viewer_expects='control center picture:'; both_pass=yes ;;
        # The same with the Network group open: the relay switch, Automatic and the server's relay (m3-relay).
        panel_network) agent_extra=''; viewer_extra="--figures --ui-pictures $out/$label --ui-panel-network";
               agent_expects=''; viewer_expects='control center picture:'; both_pass=yes ;;
        # The Network group's choices during the session (the user, 2026-11-29): relayed through m3-relay with the
        # switch on (both ends' allocations on it: a relay passes nothing to this machine's own addresses), still with
        # m3-relay chosen, direct again with both back. The agent answers each ICE restart.
        relay_switch) agent_extra=''; viewer_extra='--relay-test --seconds 45';
               agent_expects='ICE restarted: the other side offers'; viewer_expects='relay test: PASS'; both_pass=yes ;;
        # A locked PC (simulated: --test-locked; nothing is locked) whose password the viewer never gives: a command line,
        # a file sent there, a port mapping, its resolution and the clipboard are all refused. (The browse test waits
        # for the first picture, which a locked PC never sends: the unit tests hold listings and changes.)
        locked) printf 'queqiao locked test' > "$out/locked_send.txt"
                agent_extra="--test-locked --test-password locked-$RANDOM-unused --clipboard-test"
                viewer_extra="--clipboard-test --terminal-test --send-file $out/locked_send.txt --tunnel-test $tunnel_port --display-mode-test 1280x720 --seconds 14"
                agent_expects='lock: command lines, files, port mapping, the clipboard and sound wait too'
                viewer_expects='command line 1 failed: that PC is locked'; both_pass='' ;;
        # The same with the password given (a wrong one first): the holds end, and the session passes.
        locked_open) lock_password=locked-$RANDOM-$RANDOM
                agent_extra="--test-locked --test-password $lock_password"
                viewer_extra="--test-password wrong-one,$lock_password"
                agent_expects='lock: command lines, files, port mapping, the clipboard and sound go on'
                viewer_expects='password: right (4 tries left)'; both_pass=yes ;;
        # Drawing steps far faster than a person's (a modified viewer: lines across the whole screen at the widest pen,
        # 5,000 a second, for 6 s), then off: that PC draws only as fast as a person does, takes the drawing down at
        # once, and the session goes on and ends as usual (the security check of 2026-11-28, M-4).
        flood) agent_extra=''; viewer_extra='--annotate-flood 6 --seconds 16'
               agent_expects='drawing: steps came faster than a person draws'
               viewer_expects='annotate flood: PASS'; both_pass=yes ;;
        # The agent's banner and consent prompt pictured.
        allowed) agent_extra="--ask --answer allow --ui-pictures $out"; viewer_extra='';
                 agent_expects='the person at this PC allowed'; viewer_expects='RESULT PASS'; both_pass=yes ;;
        # Declined, the agent stays online until --seconds (a later --seconds wins): 30 s, then it writes its report.
        declined) agent_extra='--ask --answer deny --seconds 30'; viewer_extra='';
                  agent_expects='the person at this PC declined'; viewer_expects='the person at that PC declined'; both_pass='' ;;
        # The agent alone (no viewer) for 10 s: its main window, each page pictured 3 s on.
        main) agent_extra="--test-main-window --ui-pictures $out --seconds 10"; viewer_extra='';
              agent_expects='main window: pictures of its pages saved'; viewer_expects=''; both_pass=yes ;;
        # H.265 asked for: NVENC makes it, NVDEC decodes it (where the GPU has them; the H.264 sessions use NVDEC too).
        h265) agent_extra=''; viewer_extra="--codec h265 --ui-pictures $out/$label --picture-at 4";
              agent_expects='command from the viewer: picture: H.265'; viewer_expects='the picture is H.265 now'; both_pass=yes ;;
        # H.265 10-bit (4:2:0): the CPU converter's P010 to NVENC (Main 10), NVDEC into 16-bit planes.
        h265_10) agent_extra=''; viewer_extra="--codec h265 --ten-bit --ui-pictures $out/$label --picture-at 4";
              agent_expects='command from the viewer: picture: H.265 4:2:0 10-bit'; viewer_expects='the picture is H.265 now'; both_pass=yes ;;
        # H.265 4:4:4 10-bit asked for, as Windows' h265 session: the screen's pixels widened to R10G10B10A2 for NVENC,
        # NVDEC decodes it into three 16-bit planes.
        # The default (Automatic): AV1 where the agent makes it and the viewer's GPU decodes it: NVENC's, or SVT-AV1's on
        # the CPU where the GPU refuses NVENC (the agent's log names which).
        av1) agent_extra=''; viewer_extra="--codec automatic --ui-pictures $out/$label --picture-at 4";
              agent_expects='command from the viewer: picture: AV1 ('; viewer_expects='the picture is AV1 now'; both_pass=yes ;;
        # An older driver (NVENC API 11.1, forced): no AV1, so Automatic gives the next best both GPUs do, H.265.
        av1_api11) agent_env=QUEQIAO_NVENC_API=11; agent_extra=''; viewer_extra="--codec automatic --ui-pictures $out/$label --picture-at 4";
              agent_expects='command from the viewer: picture: H.265 4:2:0 (NVIDIA NVENC H.265 4:2:0 (direct, API 11.1)'; viewer_expects='the picture is H.265 now'; both_pass=yes ;;
        # H.264 asked for: the path every GPU has, through NVENC.
        h264) agent_extra=''; viewer_extra="--codec h264 --ui-pictures $out/$label --picture-at 4";
              agent_expects='command from the viewer: picture: H.264 (NVIDIA NVENC H.264 4:2:0'; viewer_expects=''; both_pass=yes ;;
        h265_444) agent_extra=''; viewer_extra="--codec h265 --chroma444 --ten-bit --ui-pictures $out/$label --picture-at 4";
              agent_expects='command from the viewer: picture: H.265 4:4:4 10-bit'; viewer_expects='the picture is H.265 now'; both_pass=yes ;;
        # The session through a network change (QUEQIAO_FORCE=move: gathering again as on a new network, after 6 s): the
        # viewer's, the agent's; then the viewer's server connection lost at 4 s and made again, its network changed at
        # 9 s (the restart's signaling through the new connection). The ICE restart brings the other side back.
        move_viewer) agent_extra=''; viewer_extra='--force move:6';
                agent_expects='ICE restarted: the other side offers'; viewer_expects='again after'; both_pass=yes ;;
        move_agent) agent_extra='--force move:6'; viewer_extra='';
                agent_expects='again after'; viewer_expects='ICE restarted: the other side offers'; both_pass=yes ;;
        account_drop) agent_extra=''; viewer_extra='--force account-drop:4,move:9';
                agent_expects='ICE restarted: the other side offers'; viewer_expects='the server connection is back'; both_pass=yes ;;
        ui) agent_extra=''; viewer_extra='';
            agent_expects='RESULT PASS'; viewer_expects='sessions from the device list'; both_pass=yes ;;
        # The update feed out of the release (the user, 2026-11-29): the repository's cannot be reached (a closed port
        # here), so the agent asks the account server, which keeps the release's signed manifests (update/). A test
        # build trusts the test key only: the release key's signature is refused, by name, so the copy came and was
        # checked. The agent alone (as main): a session holds its account loop, so the copy waits for its end. Then the
        # copies are taken away again.
        update_copy) mkdir -p "$data/update" && cp update/queqiao-update*.json* "$data/update/"
               mkdir -p "$XDG_CONFIG_HOME/queqiao"
               printf 'feed=http://127.0.0.1:9/\nfirst_check_seconds=2\n' > "$XDG_CONFIG_HOME/queqiao/update.conf"
               agent_extra='--update-test --seconds 12'; viewer_extra='';
               agent_expects="the account server's copy: the update is not signed by the release key: refused"
               viewer_expects=''; both_pass='' ;;
        # The session window under a window manager (xfwm4 on the viewer's screen for this session): full screen on and
        # off, from a normal and a maximised window, minimised and restored; the bar and the card show and hide with it;
        # the card dragged out of the window stays in it, its close button closes it.
        window) agent_extra=''; viewer_extra='--window-test --seconds 26';
                agent_expects='RESULT PASS'; viewer_expects='window test: done'; both_pass=yes ;;
        *) echo "unknown session $label"; why="$why unknown-$label"; continue ;;
    esac
    # One session, where a viewer comes (main has none).
    agent_sessions=(--sessions 1)
    { [ "$label" = main ] || [ "$label" = update_copy ]; } && agent_sessions=()
    mkdir -p "$out/$label"
    # shellcheck disable=SC2086
    env $agent_env DISPLAY=:91 "$bin/queqiao-agent" $account "${agent_sessions[@]}" --seconds $(( seconds + 60 )) --verify-input \
        --report "$out/agent_$label.txt" $agent_extra > "$out/agent_$label.out" 2>&1 &
    agent=$!
    sleep 2
    # shellcheck disable=SC2086
    target=(--device "$device")
    [ "$label" = ui ] && target=(--ui-test "$device")
    wm=''
    if [ "$label" = window ]; then
        DISPLAY=:92 xfwm4 --compositor=off --sm-client-disable > "$out/xfwm4.log" 2>&1 &
        wm=$!
        sleep 2
    fi
    # The direct session's drawing (--annotate-test, a magenta stroke): the agent's screen pictured twice a second
    # meanwhile, its magenta pixels counted; the most of them pictured (agent_annotation.png); none at the end.
    grabber=''
    # The flood session: the stroke across the top (through the banner, 520 x 40 at the top in the middle) shows
    # beside the banner, never over it (the security check of 2026-11-28, M-5).
    if [ "$label" = flood ]; then
        python3 - "$out" :91 12 > "$out/banner_cut.txt" 2>&1 << 'EOF' &
import sys, time
from PIL import ImageChops, ImageGrab
out, display, seconds = sys.argv[1], sys.argv[2], float(sys.argv[3])
def magenta(image):
    r, g, b = image.convert("RGB").split()
    mask = ImageChops.multiply(ImageChops.multiply(r.point(lambda v: 255 if v > 180 else 0),
                                                   g.point(lambda v: 255 if v < 90 else 0)),
                               b.point(lambda v: 255 if v > 180 else 0))
    return mask.histogram()[255]
began, over, beside, best = time.time(), 0, 0, None
while time.time() - began < seconds:
    try:
        screen = ImageGrab.grab(xdisplay=display)
        left = (screen.width - 520) // 2
        now_over = magenta(screen.crop((left + 4, 4, left + 516, 36)))
        now_beside = magenta(screen.crop((100, 4, left - 40, 36)))
        over = max(over, now_over)
        if now_beside > beside:
            beside, best = now_beside, screen
    except Exception as error:
        print("grab:", error)
    time.sleep(0.5)
if best is not None:
    best.crop((0, 0, best.width, 120)).save(out + "/agent_banner_cut.png")
print(f"BANNER_CUT magenta over the banner {over}, beside it {beside}")
EOF
        grabber=$!
    fi
    if [ "$label" = direct ]; then
        python3 - "$out" :91 $(( seconds + 4 )) > "$out/annotation_screen.txt" 2>&1 << 'EOF' &
import sys, time
from PIL import ImageChops, ImageGrab
out, display, seconds = sys.argv[1], sys.argv[2], float(sys.argv[3])
def magenta(image):
    r, g, b = image.convert("RGB").split()
    mask = ImageChops.multiply(ImageChops.multiply(r.point(lambda v: 255 if v > 180 else 0),
                                                   g.point(lambda v: 255 if v < 90 else 0)),
                               b.point(lambda v: 255 if v > 180 else 0))
    return mask.histogram()[255]
began, most, most_at, last, best = time.time(), 0, 0.0, -1, None
while time.time() - began < seconds:
    try:
        screen = ImageGrab.grab(xdisplay=display)
        last = magenta(screen)
        if last > most:
            most, most_at, best = last, time.time() - began, screen
    except Exception as error:
        print("grab:", error)
    time.sleep(0.5)
if best is not None:
    best.save(out + "/agent_annotation.png")
print(f"ANNOTATION_SCREEN most {most} at {most_at:.1f} s, last {last}")
EOF
        grabber=$!
    fi
    viewer_code=none
    if [ "$label" != main ] && [ "$label" != update_copy ]; then
    DISPLAY=:92 "$bin/queqiao-viewer" $account "${target[@]}" --seconds "$seconds" --input-test --width 960 \
        --codec h264 --report "$out/viewer_$label.txt" $viewer_extra > "$out/viewer_$label.out" 2>&1
    viewer_code=$?
    fi
    [ -n "$wm" ] && { kill "$wm" 2> /dev/null; wait "$wm" 2> /dev/null; }
    [ -n "$grabber" ] && wait "$grabber"
    # The agent leaves after its one session, or at its --seconds.
    for _ in $(seq $(( (seconds + 70) * 5 ))); do kill -0 "$agent" 2> /dev/null || break; sleep 0.2; done
    kill "$agent" 2> /dev/null
    wait "$agent"
    agent_code=$?
    echo "=== session '$label': agent exit $agent_code, viewer exit $viewer_code"
    echo "--- agent"; cat "$out/agent_$label.txt" 2> /dev/null || tail -20 "$out/agent_$label.out"
    echo "--- viewer"; cat "$out/viewer_$label.txt" 2> /dev/null || tail -20 "$out/viewer_$label.out"
    grep -q "$agent_expects" "$out/agent_$label.txt" 2> /dev/null || why="$why $label-agent"
    [ "$label" = update_copy ] && rm -rf "$data/update" "$XDG_CONFIG_HOME/queqiao/update.conf"
    if [ -n "$viewer_expects" ]; then
        grep -q "$viewer_expects" "$out/viewer_$label.txt" 2> /dev/null || why="$why $label-viewer"
    fi
    # The relay switch: the relay's name came with the path, the account listed it, the choice ended as it began.
    if [ "$label" = relay_switch ]; then
        for line in '^path after [0-9]* ms: relayed through 127.0.0.1:[0-9]* (m3-relay) to ' \
            'relay servers the account offers: m3-relay$' \
            '^relay choice: always through a relay off, relay server automatic$'; do
            grep -q "$line" "$out/viewer_$label.txt" 2> /dev/null || why="$why relay_switch-[$line]"
        done
    fi
    # A restart that brought the other side back, on both sides, and the session's picture after it.
    case "$label" in
        move_* | account_drop)
            for side in agent viewer; do
                grep -q "ICE restarted: the other side offers" "$out/${side}_$label.txt" 2> /dev/null || why="$why $label-$side-restart"
                grep -q "again after" "$out/${side}_$label.txt" 2> /dev/null || why="$why $label-$side-back"
            done
            ;;
    esac
    # The main window's Settings: its cards, two clicks on a switch reaching the agent (on, then back as it was: later
    # sessions share these settings), English chosen and drawn.
    if [ "$label" = main ]; then
        for line in 'settings test: [0-9]* cards on 4 tabs' \
            'settings test: clicked the switch of asking before each session twice: true' \
            'the person at this PC set: ask before each session: true' \
            'the person at this PC set: ask before each session: false' \
            "settings test: display language [A-Za-z]* -> English after choosing English, the main window's title: Queqiao"; do
            grep -q "^$line" "$out/agent_$label.txt" 2> /dev/null || why="$why main-settings"
        done
    fi
    # The flood session: the drawing never over the banner, beside it all the same.
    if [ "$label" = flood ]; then
        cat "$out/banner_cut.txt"
        grep -q '^BANNER_CUT magenta over the banner 0, beside it [1-9]' "$out/banner_cut.txt" || why="$why flood-banner-cut"
        grep -q '^drawing: off, its window taken down' "$out/agent_$label.txt" 2> /dev/null || why="$why flood-agent-off"
        grep -q '^drawing: the session banner stays above it: yes' "$out/agent_$label.txt" 2> /dev/null || why="$why flood-agent-banner"
    fi
    # The locked session: each request refused with the reason, nothing written or changed in that PC's folder.
    if [ "$label" = locked ]; then
        for line in '^command from the viewer refused, this PC is locked: DisplayMode' \
            'test text from the other side received: no' '^clipboard image dropped: this PC is locked'; do
            grep -q "$line" "$out/agent_$label.txt" 2> /dev/null || why="$why locked-agent($line)"
        done
        for line in '^port mapping: connection [0-9]* refused there: that PC is locked' '^tunnel test: FAIL' \
            '^file failed: locked_send.txt: that PC is locked' 'test text from the other side received: no'; do
            grep -q "$line" "$out/viewer_$label.txt" 2> /dev/null || why="$why locked-viewer($line)"
        done
        grep -q '^port mapping: connection' "$out/agent_$label.txt" 2> /dev/null && why="$why locked-agent-connected"
    fi
    # The window test's states (see the window session above).
    if [ "$label" = window ]; then
        for state in 'in full screen' 'after full screen' 'maximized, in full screen' 'maximized, after full screen' 'restored'; do
            grep -q "^window test: $state: bar shown true, in front true, seen [a-z]*; card shown true, in front true " \
                "$out/viewer_$label.txt" 2> /dev/null || why="$why window-$(echo "$state" | tr -d ' ,')"
        done
        grep -q '^window test: minimized: bar shown false, .*; card shown false, ' "$out/viewer_$label.txt" 2> /dev/null ||
            why="$why window-minimized"
        for line in 'window test: card inside the window after dragging it out: true' \
            'window test: bar inside the window after dragging it out: true' \
            'window test: card closed by its button: true' 'card of figures: closed with its button' \
            "this PC's input method in the session window: off"; do
            grep -q "^$line" "$out/viewer_$label.txt" 2> /dev/null || why="$why window-card"
        done
    fi
    case "$label" in
        h264 | h265* | av1*)
            # The five colours in the viewer's picture (taken 4 s after the first) against the screen itself.
            colour=$(python3 - "$out/$label/viewer_session.bmp" << 'EOF'
import sys
from PIL import Image, ImageGrab
try:
    shown = Image.open(sys.argv[1]).convert("RGB")
    screen = ImageGrab.grab(xdisplay=":91").convert("RGB")
except Exception as error:
    print("COLOUR_BAD no picture:", error)
    sys.exit()
def mean(image, x, y, half):
    pixels = [image.getpixel((x + dx, y + dy)) for dx in range(-half, half + 1) for dy in range(-half, half + 1)]
    return [round(sum(p[c] for p in pixels) / len(pixels)) for c in range(3)]
sx, sy = shown.width / screen.width, shown.height / screen.height
worst, lines = 0, []
for left in (100, 400, 700, 1000, 1300):
    x, y = left + 90, 765
    want = mean(screen, x, y, 8)
    got = mean(shown, round(x * sx), round(y * sy), 4)
    worst = max(worst, max(abs(a - b) for a, b in zip(want, got)))
    lines.append(f"{want}->{got}")
print(("COLOUR_OK" if worst <= 12 else "COLOUR_BAD"), f"largest difference {worst}:", " ".join(lines))
EOF
)
            echo "colours: $colour"
            case "$colour" in COLOUR_OK*) ;; *) why="$why $label-colours" ;; esac
            ;;
    esac
    if [ "$label" = direct ]; then
        for picture in viewer_session viewer_session_tucked; do
            [ -s "$out/$picture.bmp" ] && echo "picture: $picture.bmp" || why="$why direct-$picture-picture"
        done
        grep -qE "^bar: no Control center button|^overlay: " "$out/viewer_direct.txt" && why="$why direct-bar"
        grep -q "^terminal test: PASS" "$out/viewer_direct.txt" || why="$why direct-terminal"
        grep -q "^tunnel test: PASS" "$out/viewer_direct.txt" || why="$why direct-tunnel"
        # That PC's resolution changed for the session and back (its capture following), and its own after it.
        grep -q "^display mode test: PASS" "$out/viewer_direct.txt" || why="$why direct-display-mode"
        grep -q "captured again (1280x720)" "$out/agent_direct.txt" || why="$why direct-display-mode-capture"
        grep -q "resolution changed: captured again (1920x1080)" "$out/agent_direct.txt" || why="$why direct-display-mode-capture-back"
        [ "$(DISPLAY=:91 xrandr | grep -o "current [0-9]* x [0-9]*")" = "current 1920 x 1080" ] || why="$why direct-display-mode-left"
        # The bar's Control center opened it and it closed again; the file transfer window's test (that PC's folder
        # listed, down.txt fetched, up.txt sent), its picture, and up.txt there.
        for line in "^control center open after the click: true" "^control center closed: true" "^browse test: PASS" "^file transfer picture: "; do
            grep -q "$line" "$out/viewer_direct.txt" || why="$why direct-[$line]"
        done
        [ "$(cat "$browse_remote/up.txt" 2> /dev/null)" = 'queqiao browse test: up' ] || why="$why direct-up.txt"
        # Drawing: each step answered by the agent, its window up, the stroke on the agent's screen (the most magenta
        # pixels at one time; none at the end, after Clear and Esc) and in the viewer's picture of it.
        grep -q "^annotate test: PASS" "$out/viewer_direct.txt" || why="$why direct-annotate"
        grep -q "^drawing: stroke 1 shown" "$out/agent_direct.txt" || why="$why direct-annotate-agent"
        cat "$out/annotation_screen.txt"
        screen_line=$(grep "^ANNOTATION_SCREEN" "$out/annotation_screen.txt")
        most=$(echo "$screen_line" | awk '{print $3}'); last=$(echo "$screen_line" | awk '{print $NF}')
        { [ "${most:-0}" -ge 2000 ] && [ "${last:-1}" -eq 0 ]; } || why="$why direct-annotate-screen"
        shown=$(python3 - "$out/viewer_annotation.bmp" << 'EOF'
import sys
from PIL import Image, ImageChops
try:
    r, g, b = Image.open(sys.argv[1]).convert("RGB").split()
except Exception as error:
    print("0 (no picture:", error, ")")
    sys.exit()
mask = ImageChops.multiply(ImageChops.multiply(r.point(lambda v: 255 if v > 150 else 0),
                                               g.point(lambda v: 255 if v < 110 else 0)),
                           b.point(lambda v: 255 if v > 150 else 0))
print(mask.histogram()[255])
EOF
)
        echo "annotation in the viewer's picture: $shown magenta pixels"
        [ "${shown%% *}" -ge 500 ] 2> /dev/null || why="$why direct-annotate-picture"
    fi
    pictures=''
    [ "$label" = allowed ] && pictures='banner prompt'
    [ "$label" = main ] && pictures='main_devices main_help main_transfers main_settings'
    for picture in $pictures; do
        [ -s "$out/$picture.bmp" ] && echo "picture: $picture.bmp" || why="$why $label-$picture-picture"
    done
    if [ "$label" = ui ]; then
        for picture in login devices; do
            [ -s "$out/$picture.bmp" ] && echo "picture: $picture.bmp $(stat -c %s "$out/$picture.bmp") bytes" || why="$why ui-$picture-picture"
        done
    fi
    if [ -n "$both_pass" ]; then
        grep -q "RESULT PASS" "$out/agent_$label.txt" 2> /dev/null || why="$why $label-agent-result"
    fi
done
# The viewers' anonymous path reports, counted by the server (sessions direct on 127.0.0.1, by ICE's candidates).
"$bin/queqiao-server" path-stats --data "$data" > "$out/path_stats.txt" 2>&1
echo "=== path-stats"; cat "$out/path_stats.txt"
grep -qE "^[a-z]+ +[a-z]+ +($direct_by) +" "$out/path_stats.txt" || why="$why path-stats"
kill "$server" "$web" 2> /dev/null
echo "=== forms"
DISPLAY=:92 timeout 60 "$bin/examples/linux_forms_probe" "$out" | tee "$out/forms.txt"
grep -q FORMS_PASS "$out/forms.txt" || why="$why forms"
kill "$clock" "$term" "${colours[@]}" 2> /dev/null
if [ -z "$why" ]; then echo M3_LINUX_PASS; else echo "M3_LINUX_FAIL$why"; fi
