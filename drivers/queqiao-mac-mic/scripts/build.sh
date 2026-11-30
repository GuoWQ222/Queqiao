#!/bin/bash
# Builds the virtual microphone's bundle, QueqiaoMicrophone.driver (Apple silicon and Intel in one binary), signed
# ad hoc (or with the identity in QUEQIAO_SIGN_IDENTITY). Needs Xcode's command line tools on a Mac.
# Usage: build.sh [output folder] [version]   (defaults: target/macos-driver, 0.1.0)
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
out=${1:-target/macos-driver}
version=${2:-0.1.0}
bundle="$out/QueqiaoMicrophone.driver"
rm -rf "$bundle"
mkdir -p "$bundle/Contents/MacOS"
clang -arch arm64 -arch x86_64 -mmacosx-version-min=11.0 -O2 -Wall -Wextra \
    -bundle -framework CoreAudio -framework CoreFoundation \
    -o "$bundle/Contents/MacOS/QueqiaoMicrophone" "$here/src/driver.c"
sed "s/@VERSION@/$version/g" "$here/Info.plist" > "$bundle/Contents/Info.plist"
plutil -lint "$bundle/Contents/Info.plist" > /dev/null
codesign --force --timestamp=none --sign "${QUEQIAO_SIGN_IDENTITY:--}" "$bundle"
echo "$bundle"
