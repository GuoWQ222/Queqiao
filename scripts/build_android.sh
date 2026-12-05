#!/bin/bash
# Builds the Android app: the core for arm64-v8a, armeabi-v7a and x86_64 (scripts/build_mobile_core.sh, into the app's
# jniLibs), then the APK with Gradle (mobile/android). Needs ANDROID_HOME (the SDK), a JDK 17, the NDK (NDK_HOME)
# and Gradle 8.10 (GRADLE, default gradle on the PATH).
# Usage: scripts/build_android.sh [debug|release] [play] (default debug). Prints APK_BUILT <apk> or APK_FAIL <step>.
# play: the Google Play build, without Queqiao keyboard (docs/MOBILE.md), into mobile/android/app/build-play.
# A release APK is for people: it needs the server built in (QUEQIAO_DEFAULT_SERVER and QUEQIAO_DEFAULT_PIN; the login
# page then shows no server fields), or QUEQIAO_NO_SERVER=1 when it is meant without one (a self-hosted server).
set -u
cd "$(dirname "$0")/.." || exit 1
kind=${1:-debug}
case ${2:-} in
    '') build=build; property= ;;
    play) build=build-play; property=-Pqueqiao.play=true ;;
    *) echo "APK_FAIL unknown variant $2 (play or none)"; exit 1 ;;
esac
if [ "$kind" = release ] && [ "${QUEQIAO_NO_SERVER:-0}" != 1 ] \
    && { [ -z "${QUEQIAO_DEFAULT_SERVER:-}" ] || [ -z "${QUEQIAO_DEFAULT_PIN:-}" ]; }; then
    echo "APK_FAIL a release APK needs QUEQIAO_DEFAULT_SERVER and QUEQIAO_DEFAULT_PIN (or QUEQIAO_NO_SERVER=1)"
    exit 1
fi
libs=mobile/android/app/src/main/jniLibs
core=$(bash scripts/build_mobile_core.sh "$libs")
if ! echo "$core" | tail -1 | grep -q CORE_BUILT; then
    echo "$core" | tail -30
    echo "APK_FAIL core"
    exit 1
fi
task=assemble$(echo "${kind:0:1}" | tr a-z A-Z)${kind:1}
# QUEQIAO_UNSIGNED=1: a release APK left unsigned, for the release keystore (app-release-unsigned.apk).
[ "${QUEQIAO_UNSIGNED:-0}" = 1 ] && property="$property -Pqueqiao.unsigned=true"
log=${CARGO_TARGET_DIR:-target}/android-gradle.log
if ! (cd mobile/android && ${GRADLE:-gradle} -q "$task" $property) > "$log" 2>&1; then
    grep -E "^e: |error:|What went wrong" -A 3 "$log" | head -40
    echo "APK_FAIL gradle (log: $log)"
    exit 1
fi
apk=$(ls mobile/android/app/"$build"/outputs/apk/"$kind"/*.apk | head -1)
echo "APK_BUILT $apk"
