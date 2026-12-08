#!/bin/bash
# The iOS app's UI tests (mobile/ios/UITests: the session's gestures as a finger makes them) in the iPhone Simulator, on
# a Mac: a queqiao-server of its own on 127.0.0.1 with one user and the stand-in PC (examples/test_agent) online on it;
# the tests log the app in and connect to it (QQ_TEST_LOGIN, QQ_TEST_PC). The app is removed from the Simulator first,
# so the tests start from its defaults. Results, logs and the .xcresult go to OUT (default /tmp/ios_results/ui).
# Needs: queqiao-server and the test agent built (as for scripts/run_ios_simulator_smoke.sh), the Xcode project made
# (xcodegen), the core built (scripts/build_ios_core.sh), Xcode.
# Prints IOS_UI_PASS or IOS_UI_FAIL <why>.
set -u
cd "$(dirname "$0")/.." || exit 1
out=${OUT:-/tmp/ios_results/ui}
bin=${CARGO_TARGET_DIR:-target}/release
rm -rf "$out"; mkdir -p "$out"
out=$(cd "$out" && pwd)
pids=()
finish() { kill "${pids[@]}" 2> /dev/null; echo "$1"; exit 0; }
[ -x "$bin/queqiao-server" ] || finish "IOS_UI_FAIL no queqiao-server"
[ -x "$bin/examples/test_agent" ] || finish "IOS_UI_FAIL no test agent"

data=$out/server
init=$("$bin/queqiao-server" init --data "$data" 2>&1)
pin=$(printf '%s\n' "$init" | grep -o 'fingerprint: [0-9a-f]\{64\}' | head -1 | cut -d' ' -f2)
[ -n "$pin" ] || { echo "$init"; finish "IOS_UI_FAIL server init"; }
password=$(head -c 16 /dev/urandom | od -An -tx1 | tr -d ' \n')
printf '%s\n' "$password" | "$bin/queqiao-server" add-user tester --data "$data" > "$out/add_user.txt" 2>&1
port=$(( 47600 + RANDOM % 300 ))
"$bin/queqiao-server" serve --listen "127.0.0.1:$port" --data "$data" --public-ip 127.0.0.1 --turn-port 0 \
    > "$out/server.txt" 2>&1 &
pids+=($!)
for _ in $(seq 50); do nc -z 127.0.0.1 "$port" 2> /dev/null && break; sleep 0.2; done

device=$(xcrun simctl list devices available | grep -m1 -oE 'iPhone [^(]*\(([0-9A-F-]{36})\)' | grep -oE '[0-9A-F-]{36}')
[ -n "$device" ] || finish "IOS_UI_FAIL no iPhone in the Simulator"
xcrun simctl boot "$device" > /dev/null 2>&1
xcrun simctl bootstatus "$device" -b > /dev/null 2>&1
xcrun simctl uninstall "$device" com.queqiao.app > /dev/null 2>&1
# The phone in Chinese, so its keyboard is Chinese Pinyin (its keyboards follow the phone's language), for the test
# that types Chinese with it (the other tests start the app in English). Put back afterwards. Read when the phone
# starts.
xcrun simctl spawn "$device" defaults write -g AppleLanguages -array zh-Hans-CN en-US
xcrun simctl spawn "$device" defaults write -g AppleLocale zh_CN
xcrun simctl shutdown "$device" > /dev/null 2>&1
xcrun simctl boot "$device" > /dev/null 2>&1
xcrun simctl bootstatus "$device" -b > /dev/null 2>&1

# The stand-in PC, online for as long as the tests may take (its folder absolute: it is its XDG_CONFIG_HOME), taking
# their sessions one after another (each test connects; the relay test three times).
QQ_TEST_DISPLAYS=3 "$bin/examples/test_agent" "$out/agent" "127.0.0.1:$port" "$pin" tester "$password" sim-test-pc 600 \
    "$out/agent_report.txt" 12 > "$out/agent.txt" 2>&1 &
pids+=($!)
sleep 3

TEST_RUNNER_QQ_TEST_LOGIN="127.0.0.1:$port|$pin|tester|$password" TEST_RUNNER_QQ_TEST_PC=sim-test-pc \
    xcodebuild test -project mobile/ios/Queqiao.xcodeproj -scheme Queqiao \
    -destination "platform=iOS Simulator,id=$device" -derivedDataPath build/sim CODE_SIGNING_ALLOWED=NO \
    -only-testing:QueqiaoUITests -resultBundlePath "$out/ui.xcresult" > "$out/test.txt" 2>&1
code=$?
grep -E "error:|Test Case .*(passed|failed)|XCTAssert|\*\* TEST" "$out/test.txt" | head -40
xcrun simctl spawn "$device" defaults write -g AppleLanguages -array en-US
xcrun simctl spawn "$device" defaults write -g AppleLocale en_US
xcrun simctl shutdown "$device" > /dev/null 2>&1
[ "$code" -eq 0 ] && grep -q '\*\* TEST SUCCEEDED \*\*' "$out/test.txt" || finish "IOS_UI_FAIL xcodebuild test ($code)"
grep -q "Test Case .* passed" "$out/test.txt" || finish "IOS_UI_FAIL no test ran"
# What the Pinyin test chose reached the PC as typed text.
if grep -q "testPinyinTypesChinese.* passed" "$out/test.txt"; then
    grep -q "^typed: .*你好" "$out/agent.txt" || finish "IOS_UI_FAIL the Pinyin test's 你好 did not reach the PC"
fi
finish IOS_UI_PASS
