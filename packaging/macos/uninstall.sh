#!/bin/sh
# Removes Queqiao from this Mac: sudo "/Applications/Queqiao.app/Contents/Resources/uninstall.sh" (the package puts
# it there; scripts/package_macos.sh). Everything the package and the service put in place goes: the launchd jobs, the
# app, the virtual microphone, the service's state and logs, the sleep settings it changed (put back first) and the
# package's receipt. Each person's own settings and saved login (~/Library/Application Support/Queqiao) stay, as an
# app's settings do when the app is removed; --all removes them for every account too.
set -u
if [ "$(/usr/bin/id -u)" != 0 ]; then
    echo "run it as root: sudo $0" >&2
    exit 1
fi
LABEL_SERVICE=com.queqiao.service
LABEL_AGENT=com.queqiao.agent
STATE="/Library/Application Support/Queqiao"
/bin/launchctl bootout "system/$LABEL_SERVICE" 2> /dev/null || true
for uid in $(/bin/ps -axo uid=,comm= | /usr/bin/awk '$2 ~ /queqiao-(agent|viewer)$/ { print $1 }' | /usr/bin/sort -u); do
    [ "$uid" = 0 ] || /bin/launchctl bootout "gui/$uid/$LABEL_AGENT" 2> /dev/null || true
done
/usr/bin/pkill -x queqiao-agent 2> /dev/null || true
/usr/bin/pkill -x queqiao-viewer 2> /dev/null || true
/usr/bin/pkill -x queqiao-service 2> /dev/null || true
# The sleep timers before Queqiao kept the Mac awake ("AC Power=10" ...).
if [ -f "$STATE/sleep_before.txt" ]; then
    while IFS='=' read -r source minutes; do
        case "$source" in
            "AC Power") /usr/bin/pmset -c sleep "$minutes" ;;
            "Battery Power") /usr/bin/pmset -b sleep "$minutes" ;;
            "UPS Power") /usr/bin/pmset -u sleep "$minutes" ;;
        esac
    done < "$STATE/sleep_before.txt"
fi
/bin/rm -f "/Library/LaunchDaemons/$LABEL_SERVICE.plist" "/Library/LaunchAgents/$LABEL_AGENT.plist"
if [ -d /Library/Audio/Plug-Ins/HAL/QueqiaoMicrophone.driver ]; then
    /bin/rm -rf /Library/Audio/Plug-Ins/HAL/QueqiaoMicrophone.driver
    /bin/launchctl kickstart -k system/com.apple.audio.coreaudiod 2> /dev/null || /usr/bin/killall coreaudiod 2> /dev/null || true
fi
/bin/rm -rf "$STATE" /Library/Logs/Queqiao /var/run/queqiao
if [ "${1:-}" = --all ]; then
    for home in /Users/*; do
        /bin/rm -rf "$home/Library/Application Support/Queqiao" "$home/Library/Caches/Queqiao" "$home/Library/Logs/Queqiao"
        /bin/rm -f "$home/Library/LaunchAgents/$LABEL_AGENT.plist"
    done
    /bin/rm -rf "/var/root/Library/Application Support/Queqiao"
fi
/usr/sbin/pkgutil --forget com.queqiao.mac.pkg > /dev/null 2>&1 || true
# Last: this script is inside the app.
/bin/rm -rf /Applications/Queqiao.app
echo "Queqiao is removed."
