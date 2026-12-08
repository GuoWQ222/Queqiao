#!/bin/bash
# Queqiao's macOS installer package (docs/MACOS.md): Queqiao-<version>.pkg, from one release build for Apple silicon and
# one for Intel, made universal (lipo), and packaging/macos. On a Mac with Xcode's command line tools and Rust (both
# targets: rustup target add aarch64-apple-darwin x86_64-apple-darwin); CI runs it (.github/workflows/macos.yml).
#
# What goes where:
#   /Applications/Queqiao.app                          the agent (the app's program), the viewer and the service in
#                                                      Contents/MacOS; the icon, the virtual microphone (when built) and
#                                                      uninstall.sh in Contents/Resources; signed (ad hoc, or with
#                                                      --sign's certificate) with the hardened runtime and the
#                                                      microphone entitlement
#   /Library/LaunchDaemons/com.queqiao.service.plist   the service (root)
#   /Library/LaunchAgents/com.queqiao.agent.plist      the agent in each session and at the login window
# The package's scripts stop the running Queqiao first and start the new one (packaging/macos/scripts).
#
# Usage: scripts/package_macos.sh [--test] [--version x.y.z] [--out <folder>] [--sign <identity> [--keychain <file>]]
#        (--server <host:port> --pin <sha256> | --no-server)
#   --test     the tests' build (the test-switches features); never published
#   --version  the package's and the programs' version (QUEQIAO_VERSION; default the workspace's)
#   --out      where the package goes (default $CARGO_TARGET_DIR/packages)
#   --server, --pin  the account server built in and its certificate's fingerprint (the login form then shows no
#              server fields). Not secret (every program that connects shows it), but given here rather than kept in
#              the public repository.
#   --no-server  a package without a server built in, meant so (a self-hosted server: every new person types it and
#              its SHA-256). One of the two is needed, except with --test.
#   --arch     aarch64 or x86_64: one architecture only (quicker; tests), not universal
#   --sign     the code-signing identity (its SHA-1 or name) every program is signed with, instead of ad hoc. macOS
#              keeps its permissions (Screen Recording, Accessibility, ...) for a program by its signature: signed by
#              the same certificate each time, an update keeps them (ad hoc, each build is a new program and they are
#              asked again). A self-signed certificate is enough for that; a Developer ID also spares the first
#              opening's warning. --keychain: the keychain that holds it (unlocked by the caller).
#   --microphone <QueqiaoMicrophone.driver>  the virtual microphone's bundle to put in the app (else none): what
#              drivers/queqiao-mac-mic/scripts/build.sh makes; the service installs it from there
# Environment: CARGO_ARGS (more for cargo build, e.g. --offline).
# Prints PACKAGE_PKG <file>, then PACKAGE_DONE, or PACKAGE_FAIL <step>.
set -u
ws=$(cd "$(dirname "$0")/.." && pwd)
target=${CARGO_TARGET_DIR:-$ws/target}
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$ws/Cargo.toml" | head -1)
test=0
out=$target/packages
server=''
pin=''
no_server=0
arches=(aarch64 x86_64)
microphone=''
identity=-
keychain=''
while [ $# -gt 0 ]; do
    case "$1" in
        --test) test=1 ;;
        --version) version=$2; shift ;;
        --out) out=$2; shift ;;
        --server) server=$2; shift ;;
        --pin) pin=$2; shift ;;
        --no-server) no_server=1 ;;
        --arch) arches=("$2"); shift ;;
        --microphone) microphone=$2; shift ;;
        --sign) identity=$2; shift ;;
        --keychain) keychain=$2; shift ;;
        *) echo "PACKAGE_FAIL unknown option $1"; exit 2 ;;
    esac
    shift
done
fail() { echo "PACKAGE_FAIL $1"; exit 1; }
[ "$(uname -s)" = Darwin ] || fail "this makes the macOS package on a Mac"
echo "$version" | grep -qE '^[0-9]+\.[0-9]+\.[0-9]+$' || fail "version $version is not x.y.z"
for arch in "${arches[@]}"; do
    case "$arch" in aarch64|x86_64) ;; *) fail "--arch $arch: aarch64 or x86_64" ;; esac
done
# Packages for people have the server built in, or say they are meant without one (as scripts/package_linux.sh).
[ "$test" = 1 ] || [ -n "$server" ] || [ "$no_server" = 1 ] \
    || fail "--server and --pin needed (built in: new people see no server fields), or --no-server for a self-hosted server"
[ "$no_server" = 1 ] && [ -n "$server" ] && fail "--no-server and --server: one or the other"
if [ -n "$server$pin" ]; then
    [ -n "$server" ] && [ -n "$pin" ] || fail "--server and --pin go together"
    echo "$server" | grep -qE '^(\[[0-9A-Fa-f:]+\]|[A-Za-z0-9.-]+):[0-9]{1,5}$' || fail "--server $server is not host:port"
    echo "$pin" | grep -qE '^[0-9a-f]{64}$' || fail "--pin is not a SHA-256 fingerprint (64 lowercase hex digits)"
fi
if [ -n "$microphone" ]; then
    [ -d "$microphone" ] && [ "$(basename "$microphone")" = QueqiaoMicrophone.driver ] \
        || fail "--microphone $microphone is not a QueqiaoMicrophone.driver bundle"
fi
# The built-in server (queqiao-account's DEFAULT_SERVER / DEFAULT_PIN): set or cleared either way, so one from the
# environment never slips in unasked.
if [ -n "$server" ]; then
    export QUEQIAO_DEFAULT_SERVER=$server QUEQIAO_DEFAULT_PIN=$pin
    echo "server built in: $server (pin ${pin:0:16}...)"
else
    unset QUEQIAO_DEFAULT_SERVER QUEQIAO_DEFAULT_PIN
    echo "server built in: none (typed in the login form)"
fi

features=()
[ $test = 1 ] && features=(--features "queqiao-agent/test-switches,queqiao-viewer/test-switches,queqiao-service/test-switches")
build_dir=$target
cargo_home=${CARGO_HOME:-$HOME/.cargo}
rustup_home=${RUSTUP_HOME:-$HOME/.rustup}
# ScreenCaptureKit linked weakly in every program (capture and the system's sound link it; the agent's build script
# says so for the agent alone), so they start on macOS 11 and 12.0-12.2, which lack it.
weak=-Clink-arg=-Wl,-weak_framework,ScreenCaptureKit
export CARGO_ENCODED_RUSTFLAGS=$weak
if [ $test = 0 ]; then
    # A shipping build: nothing of the build machine in the programs (as scripts/package_linux.sh): Rust's and the C
    # libraries' source paths rewritten. In a folder of its own, with other flags than the tests' builds.
    build_dir=$target/ship
    sep=$(printf '\037')
    export CARGO_ENCODED_RUSTFLAGS="$weak$sep--remap-path-prefix=$cargo_home=cargo$sep--remap-path-prefix=$rustup_home=rustup$sep--remap-path-prefix=$build_dir=target$sep--remap-path-prefix=$ws=queqiao"
    prefix_maps="-ffile-prefix-map=$cargo_home=cargo -ffile-prefix-map=$build_dir=target -ffile-prefix-map=$ws=queqiao"
    export CFLAGS="${CFLAGS:-} $prefix_maps" CXXFLAGS="${CXXFLAGS:-} $prefix_maps"
fi
# macOS 11 is the oldest the programs run on (ScreenCaptureKit from 12.3, with fallbacks before it).
export MACOSX_DEPLOYMENT_TARGET=11.0
mkdir -p "$out" || fail "out folder"
out=$(cd "$out" && pwd)

# OpenSSL (str0m's DTLS), built here for each architecture and linked statically, from the source the openssl-src crate
# carries (the version Cargo.lock names): the crate's own build (the agent's "vendored") bakes its build folder into
# libcrypto (the engines' and modules' folders, under --prefix) and its compiler flags with our -ffile-prefix-map
# (the build machine's folders) into the version text. Here: /usr/local as the prefix (as an installed OpenSSL), no
# engines or modules (nothing loaded at run time), and none of our C flags (OpenSSL's own file names are relative).
# The options are the crate's, plus no-engine.
openssl_version=$(awk '/^name = "openssl-src"$/ { getline; gsub(/"/, "", $3); print $3 }' "$ws/Cargo.lock")
[ -n "$openssl_version" ] || fail "openssl-src's version not in Cargo.lock"
# shellcheck disable=SC2086
(cd "$ws" && cargo fetch -q ${CARGO_ARGS:-}) || fail "cargo fetch"
openssl_source=$(ls -d "$cargo_home"/registry/src/*/"openssl-src-$openssl_version"/openssl 2> /dev/null | head -1)
[ -f "$openssl_source/Configure" ] || fail "no source of OpenSSL (openssl-src $openssl_version) in $cargo_home"
build_openssl() {
    local arch=$1 config folder=$out/openssl-$1
    case "$arch" in
        aarch64) config=darwin64-arm64-cc ;;
        x86_64) config=darwin64-x86_64-cc ;;
    esac
    rm -rf "$folder" && mkdir -p "$folder/source" && cp -R "$openssl_source/." "$folder/source/" || return 1
    (
        cd "$folder/source" || exit 1
        unset CFLAGS CXXFLAGS
        perl ./Configure "$config" --prefix=/usr/local --openssldir=/usr/local/ssl --libdir=lib no-shared no-module \
            no-engine no-tests no-comp no-zlib no-zlib-dynamic no-legacy no-ssl3 no-md2 no-rc5 no-weak-ssl-ciphers \
            no-camellia no-idea no-seed > "$folder/configure.log" 2>&1 \
            && make -j "$(sysctl -n hw.ncpu)" build_libs > "$folder/make.log" 2>&1 \
            && make install_dev DESTDIR="$folder/install" > "$folder/install.log" 2>&1
    ) || { tail -20 "$folder"/*.log >&2; return 1; }
    echo "$folder/install/usr/local"
}

programs=(queqiao-agent queqiao-viewer queqiao-service)
built=()
for arch in "${arches[@]}"; do
    triple=$arch-apple-darwin
    echo "building OpenSSL $openssl_version for $triple"
    openssl_dir=$(build_openssl "$arch") || fail "OpenSSL for $triple"
    echo "building for $triple"
    # One cargo run for all three. OpenSSL is the one built above, not the crate's own (OPENSSL_NO_VENDOR).
    # shellcheck disable=SC2086
    (cd "$ws" && CARGO_TARGET_DIR=$build_dir QUEQIAO_VERSION=$version OPENSSL_NO_VENDOR=1 OPENSSL_STATIC=1 \
        OPENSSL_DIR=$openssl_dir cargo build --release -q ${CARGO_ARGS:-} \
        --target "$triple" -p queqiao-agent -p queqiao-viewer -p queqiao-service ${features[@]+"${features[@]}"}) || fail "build $triple"
    built+=("$build_dir/$triple/release")
done
unset CARGO_ENCODED_RUSTFLAGS CFLAGS CXXFLAGS

stage=$out/macos-stage-$version
rm -rf "$stage" && mkdir -p "$stage/root" || fail stage
root=$stage/root
app=$root/Applications/Queqiao.app
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$root/Library/LaunchDaemons" "$root/Library/LaunchAgents" \
    || fail "app folders"

# The programs: universal (both architectures in one file) unless one was asked for, without local symbols.
for program in "${programs[@]}"; do
    inputs=()
    for folder in "${built[@]}"; do inputs+=("$folder/$program"); done
    if [ ${#inputs[@]} -gt 1 ]; then
        lipo -create -output "$app/Contents/MacOS/$program" "${inputs[@]}" || fail "lipo $program"
    else
        cp "${inputs[0]}" "$app/Contents/MacOS/$program" || fail "copy $program"
    fi
    # Without the local symbols and the debug map (its object files' paths in the build folder).
    strip -S -x "$app/Contents/MacOS/$program" 2> /dev/null || true
    chmod 755 "$app/Contents/MacOS/$program"
    lipo -info "$app/Contents/MacOS/$program"
done
# A program that links ScreenCaptureKit strongly would not start before macOS 12.3.
for program in "${programs[@]}"; do
    if otool -arch all -l "$app/Contents/MacOS/$program" \
        | awk '/^ *cmd /{strong=($2=="LC_LOAD_DYLIB")} /^ *name .*ScreenCaptureKit/{if(strong)found=1} END{exit !found}'; then
        fail "$program links ScreenCaptureKit strongly"
    fi
done
echo "ScreenCaptureKit linked weakly (the programs start on macOS 11)"
sed "s/@VERSION@/$version/g" "$ws/packaging/macos/Info.plist.in" > "$app/Contents/Info.plist" || fail Info.plist
plutil -lint "$app/Contents/Info.plist" > /dev/null || fail "Info.plist is not a valid property list"
printf 'APPL????' > "$app/Contents/PkgInfo"
install -m 0755 "$ws/packaging/macos/uninstall.sh" "$app/Contents/Resources/uninstall.sh" || fail uninstall.sh
if [ -n "$microphone" ]; then
    ditto "$microphone" "$app/Contents/Resources/QueqiaoMicrophone.driver" || fail "copy the microphone"
fi

# The icon: each image of assets/queqiao.ico (PNGs, 16 to 256 pixels) in an iconset, the 512 one scaled from the
# largest, made into Queqiao.icns by iconutil.
iconset=$stage/Queqiao.iconset
mkdir -p "$iconset"
python3 - "$ws/assets/queqiao.ico" "$iconset" << 'PY' || fail "icons from the .ico"
import os, struct, sys
data = open(sys.argv[1], 'rb').read()
images = {}
for i in range(struct.unpack_from('<H', data, 4)[0]):
    w, h, _, _, _, _, length, offset = struct.unpack_from('<BBBBHHII', data, 6 + 16 * i)
    image = data[offset:offset + length]
    if image.startswith(b'\x89PNG') and (w or 256) == (h or 256):
        images[w or 256] = image
# iconutil's names: icon_<n>x<n>.png and icon_<n>x<n>@2x.png (twice the pixels).
for size in (16, 32, 128, 256):
    for scale, suffix in ((1, ''), (2, '@2x')):
        pixels = size * scale
        if pixels in images:
            open(os.path.join(sys.argv[2], f'icon_{size}x{size}{suffix}.png'), 'wb').write(images[pixels])
PY
if [ -f "$iconset/icon_256x256.png" ]; then
    sips -z 512 512 "$iconset/icon_256x256.png" --out "$iconset/icon_256x256@2x.png" > /dev/null 2>&1 || true
fi
iconutil -c icns "$iconset" -o "$app/Contents/Resources/Queqiao.icns" || fail iconutil

install -m 0644 "$ws/packaging/macos/com.queqiao.service.plist" "$root/Library/LaunchDaemons/" || fail "service plist"
install -m 0644 "$ws/packaging/macos/com.queqiao.agent.plist" "$root/Library/LaunchAgents/" || fail "agent plist"
for plist in "$root"/Library/Launch*/*.plist; do plutil -lint "$plist" > /dev/null || fail "$plist is not valid"; done

# Nothing of the build machine in the programs, the release key and not the test key, the server asked for (as
# scripts/package_linux.sh checks them).
if [ $test = 0 ]; then
    for program in "${programs[@]}"; do
        for folder in "$HOME" "$cargo_home" "$rustup_home" "$target" "$ws"; do
            if grep -q -a -F -- "$folder/" "$app/Contents/MacOS/$program"; then
                # Which texts hold it, so the source can be found.
                strings -a "$app/Contents/MacOS/$program" | grep -F -- "$folder/" | sort -u | head -20
                fail "$program holds the build machine's folder $folder"
            fi
        done
    done
    echo "no build machine folders in the programs"
    test_key=$(sed -n 's/^pub const TEST_KEY: &str = "\([0-9a-f]\{64\}\)";/\1/p' "$ws/crates/queqiao-update/src/lib.rs")
    release_key=$(sed -n 's/^pub const RELEASE_KEY: &str = "\([0-9a-f]\{64\}\)";/\1/p' "$ws/crates/queqiao-update/src/lib.rs")
    [ -n "$test_key" ] && [ -n "$release_key" ] || fail "TEST_KEY or RELEASE_KEY not found in queqiao-update"
    for program in queqiao-agent queqiao-service; do
        ! grep -q -a -F -- "$test_key" "$app/Contents/MacOS/$program" || fail "$program holds the test key"
        grep -q -a -F -- "$release_key" "$app/Contents/MacOS/$program" || fail "$program does not hold the release key"
    done
    echo "release key: ${release_key:0:16}... (not the test key)"
fi
if [ -n "$server" ]; then
    for program in queqiao-agent queqiao-viewer; do
        grep -q -a -F -- "$server" "$app/Contents/MacOS/$program" && grep -q -a -F -- "$pin" "$app/Contents/MacOS/$program" \
            || fail "$program does not have the server $server built in"
    done
    echo "server built in (agent, viewer): $server"
fi

# Signed with the hardened runtime, the nested code first, the app last: ad hoc, or with --sign's certificate. macOS
# keys its permissions (Screen Recording, Accessibility) to the signature: signed ad hoc they are asked again after
# each update, signed by one certificate they are kept (its designated requirement: the identifier and that
# certificate).
entitlements=$ws/packaging/macos/entitlements.plist
signing=(--sign "$identity")
[ -n "$keychain" ] && signing+=(--keychain "$keychain")
sign() { codesign --force --timestamp=none --options runtime --entitlements "$entitlements" "${signing[@]}" "$@"; }
if [ -n "$microphone" ]; then
    codesign --force --timestamp=none "${signing[@]}" "$app/Contents/Resources/QueqiaoMicrophone.driver" \
        || fail "sign the microphone"
fi
for program in queqiao-viewer queqiao-service; do
    sign --identifier "com.queqiao.mac.${program#queqiao-}" "$app/Contents/MacOS/$program" || fail "sign $program"
done
sign "$app" || fail "sign the app"
codesign --verify --deep --strict "$app" || fail "the app's signature does not verify"
codesign -d --entitlements - "$app" 2> /dev/null | grep -q audio-input || fail "the app lacks the microphone entitlement"
if [ "$identity" != - ]; then
    # A certificate's requirement, not the ad hoc signature's (its cdhash): "certificate leaf" from a CA's certificate
    # (a Developer ID), "certificate root = H..." from a self-signed one, which is its own root.
    requirement=$(codesign -dr - "$app" 2> /dev/null | sed -n 's/.*designated => //p')
    echo "$requirement" | grep -qE 'certificate leaf|certificate root = H"' || fail "the app is not signed with $identity"
    echo "signed with $identity: $requirement"
fi

# The package: one component (the app not relocatable: installed where the launchd jobs name it), its scripts, and
# the distribution that names the architectures built (both for the universal package; a one-architecture build only
# its own, so that Installer refuses it on the other kind of Mac instead of installing programs that cannot run there).
component_plist=$stage/component.plist
pkgbuild --analyze --root "$root" "$component_plist" > /dev/null || fail "pkgbuild --analyze"
# macOS 27's pkgbuild leaves the key out of its analysis (found on a Mac with macOS 27, 2026-12-06): added there.
/usr/libexec/PlistBuddy -c "Set :0:BundleIsRelocatable false" "$component_plist" 2> /dev/null \
    || /usr/libexec/PlistBuddy -c "Add :0:BundleIsRelocatable bool false" "$component_plist" \
    || fail "component plist"
# An earlier version installed over a later one too (Installer otherwise leaves the app out, without an error): an
# update that does not run is put back so (found on a Mac with macOS 27, 2026-12-06), and a person may go back.
/usr/libexec/PlistBuddy -c "Set :0:BundleIsVersionChecked false" "$component_plist" 2> /dev/null \
    || /usr/libexec/PlistBuddy -c "Add :0:BundleIsVersionChecked bool false" "$component_plist" \
    || fail "component plist"
pkgbuild --root "$root" --component-plist "$component_plist" --identifier com.queqiao.mac.pkg --version "$version" \
    --scripts "$ws/packaging/macos/scripts" --install-location / --ownership recommended \
    "$stage/queqiao-component.pkg" > /dev/null || fail pkgbuild
hosts=
for arch in "${arches[@]}"; do
    case "$arch" in aarch64) host=arm64 ;; *) host=$arch ;; esac
    hosts=${hosts:+$hosts,}$host
done
sed -e "s/@VERSION@/$version/g" -e "s/@HOSTS@/$hosts/g" "$ws/packaging/macos/distribution.xml.in" > "$stage/distribution.xml" \
    || fail distribution
grep -q "hostArchitectures=\"$hosts\"" "$stage/distribution.xml" || fail "distribution: architectures $hosts"
pkg=$out/Queqiao-$version.pkg
rm -f "$pkg"
productbuild --distribution "$stage/distribution.xml" --package-path "$stage" "$pkg" > /dev/null || fail productbuild
pkgutil --payload-files "$stage/queqiao-component.pkg" > "$stage/payload.txt" 2> /dev/null || true
for path in ./Applications/Queqiao.app/Contents/MacOS/queqiao-agent ./Library/LaunchDaemons/com.queqiao.service.plist \
    ./Library/LaunchAgents/com.queqiao.agent.plist; do
    grep -qxF "$path" "$stage/payload.txt" || fail "the package lacks $path"
done
echo "PACKAGE_PKG $pkg ($(du -k "$pkg" | cut -f1) KB)"
echo PACKAGE_DONE
