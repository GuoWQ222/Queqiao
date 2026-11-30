#!/usr/bin/env bash
# The macOS package installed and removed on a Mac (docs/MACOS.md; .github/workflows/macos.yml runs it on a throwaway
# runner, never on a person's Mac): `installer -pkg`, then the service runs (launchd's system domain, its socket and
# status), the agent runs for the person at the screen (their gui domain) and has connected to the service, the
# programs are universal and signed (hardened runtime, the microphone entitlement); then the uninstall script, after
# which nothing of Queqiao is left (the launchd jobs, the app, the state, the package's receipt).
# Usage: scripts/run_macos_pkg_test.sh <Queqiao-x.y.z.pkg>   (sudo is used; output in $OUT, default
# /tmp/queqiao_macos_pkg). Prints MACOS_PKG_PASS or MACOS_PKG_FAIL <why> last.
set -u
pkg=${1:?usage: run_macos_pkg_test.sh <package>}
out=${OUT:-/tmp/queqiao_macos_pkg}
rm -rf "$out"; mkdir -p "$out"
app=/Applications/Queqiao.app
uid=$(id -u)
why=''
note() { why="$why $1"; echo "not as expected: $1"; }

echo "--- the package"
pkgutil --check-signature "$pkg" > "$out/signature.txt" 2>&1 || true
head -3 "$out/signature.txt"
sudo installer -pkg "$pkg" -target / > "$out/installer.txt" 2>&1 || { cat "$out/installer.txt"; echo "MACOS_PKG_FAIL installer"; exit 0; }
tail -3 "$out/installer.txt"

echo "--- installed"
for path in "$app/Contents/MacOS/queqiao-agent" "$app/Contents/MacOS/queqiao-viewer" "$app/Contents/MacOS/queqiao-service" \
    "$app/Contents/Resources/uninstall.sh" "$app/Contents/Resources/Queqiao.icns" \
    /Library/LaunchDaemons/com.queqiao.service.plist /Library/LaunchAgents/com.queqiao.agent.plist; do
    [ -e "$path" ] || note "missing $path"
done
for program in queqiao-agent queqiao-viewer queqiao-service; do
    archs=$(lipo -archs "$app/Contents/MacOS/$program" 2> /dev/null)
    echo "$program: $archs"
    case "$archs" in *arm64*x86_64*|*x86_64*arm64*) ;; *) note "$program is not universal ($archs)" ;; esac
done
codesign --verify --deep --strict "$app" 2> "$out/codesign.txt" || note "the app's signature"
codesign -dv "$app" 2>&1 | grep -E "Identifier|flags|Signature" | tee -a "$out/codesign.txt"
codesign -dv "$app" 2>&1 | grep -q "runtime" || note "no hardened runtime"
codesign -d --entitlements - "$app" 2> /dev/null | grep -q audio-input || note "no microphone entitlement"
stat -f '%Su:%Sg %Sp %N' "$app/Contents/MacOS/queqiao-service" /Library/LaunchDaemons/com.queqiao.service.plist
# The virtual microphone, where the package has it: intact (the service checks it the same way before installing it).
if [ -d "$app/Contents/Resources/QueqiaoMicrophone.driver" ]; then
    codesign --verify --strict "$app/Contents/Resources/QueqiaoMicrophone.driver" || note "the microphone's signature"
    echo "virtual microphone: in the app"
else
    echo "virtual microphone: not in this package"
fi

echo "--- the service"
running=0
for _ in $(seq 30); do
    sudo launchctl print system/com.queqiao.service > "$out/service_launchd.txt" 2>&1 \
        && grep -q "state = running" "$out/service_launchd.txt" && [ -S /var/run/queqiao/service.sock ] && { running=1; break; }
    sleep 1
done
[ "$running" = 1 ] || note "the service does not run"
"$app/Contents/MacOS/queqiao-service" status | tee "$out/service_status.txt"
grep -q '^version=' "$out/service_status.txt" || note "no service status"
ls -l /var/run/queqiao/

echo "--- the agent for $(id -un) (console: $(stat -f %Su /dev/console))"
agent_running=0
for _ in $(seq 30); do
    launchctl print "gui/$uid/com.queqiao.agent" > "$out/agent_launchd.txt" 2>&1 \
        && grep -q "state = running" "$out/agent_launchd.txt" && { agent_running=1; break; }
    sleep 1
done
[ "$agent_running" = 1 ] || note "the agent does not run in gui/$uid"
grep -E "state =|pid =|last exit" "$out/agent_launchd.txt" | head -4
connected=0
for _ in $(seq 20); do
    sudo grep -q "connected: Person" /Library/Logs/Queqiao/service.log 2> /dev/null && { connected=1; break; }
    sleep 1
done
[ "$connected" = 1 ] || note "the agent did not connect to the service"
sudo cat /Library/Logs/Queqiao/service.log > "$out/service.log" 2> /dev/null
tail -8 "$out/service.log"

echo "--- uninstall"
sudo "$app/Contents/Resources/uninstall.sh" > "$out/uninstall.txt" 2>&1 || note "uninstall.sh failed"
cat "$out/uninstall.txt"
sleep 2
for path in "$app" /Library/LaunchDaemons/com.queqiao.service.plist /Library/LaunchAgents/com.queqiao.agent.plist \
    "/Library/Application Support/Queqiao" /var/run/queqiao; do
    [ -e "$path" ] && note "left: $path"
done
sudo launchctl print system/com.queqiao.service > /dev/null 2>&1 && note "the service is still loaded"
launchctl print "gui/$uid/com.queqiao.agent" > /dev/null 2>&1 && note "the agent is still loaded"
pgrep -x queqiao-agent > /dev/null && note "an agent still runs"
pkgutil --pkgs | grep -q '^com.queqiao.mac.pkg$' && note "the package's receipt is left"

if [ -z "$why" ]; then echo MACOS_PKG_PASS; else echo "MACOS_PKG_FAIL$why"; fi
