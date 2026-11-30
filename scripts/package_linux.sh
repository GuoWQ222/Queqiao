#!/bin/bash
# Queqiao's Linux packages (docs/LINUX.md): a .deb (Ubuntu, Debian) and an .rpm (Fedora, openSUSE, RHEL), from one
# release build and packaging/linux (files.txt says what goes where). On a Linux build machine with Rust and dpkg-deb;
# the .rpm needs rpmbuild (on Ubuntu: the rpm package).
# Usage: scripts/package_linux.sh [--test] [--version x.y.z] [--out <folder>] (--server <host:port> --pin <sha256> | --no-server)
#   --test     the tests' build (the test-switches features: the options the service's test settings pass to its
#              agents); never published
#   --version  the packages' and the programs' version (QUEQIAO_VERSION; default the workspace's)
#   --out      where the packages go (default $CARGO_TARGET_DIR/packages)
#   --server, --pin  the account server built in and its certificate's fingerprint (the login form then shows no
#              server fields). Not secret (every program that connects shows it), but given here rather than kept in
#              the public repository.
#   --no-server  packages without a server built in, meant so (a self-hosted server: every new person types it and its
#              SHA-256). One of the two is needed, except with --test.
# Environment: CARGO_ARGS (more for cargo build, e.g. --offline).
# Prints PACKAGE_DEB <file>, PACKAGE_RPM <file>, then PACKAGE_DONE, or PACKAGE_FAIL <step>.
set -u
ws=$(cd "$(dirname "$0")/.." && pwd)
target=${CARGO_TARGET_DIR:-$ws/target}
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$ws/Cargo.toml" | head -1)
test=0
out=$target/packages
server=''
pin=''
no_server=0
while [ $# -gt 0 ]; do
    case "$1" in
        --test) test=1 ;;
        --version) version=$2; shift ;;
        --out) out=$2; shift ;;
        --server) server=$2; shift ;;
        --pin) pin=$2; shift ;;
        --no-server) no_server=1 ;;
        *) echo "PACKAGE_FAIL unknown option $1"; exit 2 ;;
    esac
    shift
done
fail() { echo "PACKAGE_FAIL $1"; exit 1; }
echo "$version" | grep -qE '^[0-9]+\.[0-9]+\.[0-9]+$' || fail "version $version is not x.y.z"
# Packages for people have the server built in, or say they are meant without one (the Windows installer of the v0.1.0
# release had none, 2026-11-30: every new person was asked for a server and its SHA-256).
[ "$test" = 1 ] || [ -n "$server" ] || [ "$no_server" = 1 ] \
    || fail "--server and --pin needed (built in: new people see no server fields), or --no-server for a self-hosted server"
[ "$no_server" = 1 ] && [ -n "$server" ] && fail "--no-server and --server: one or the other"
if [ -n "$server$pin" ]; then
    [ -n "$server" ] && [ -n "$pin" ] || fail "--server and --pin go together"
    echo "$server" | grep -qE '^(\[[0-9A-Fa-f:]+\]|[A-Za-z0-9.-]+):[0-9]{1,5}$' || fail "--server $server is not host:port"
    echo "$pin" | grep -qE '^[0-9a-f]{64}$' || fail "--pin is not a SHA-256 fingerprint (64 lowercase hex digits)"
fi
# The built-in server (queqiao-account's DEFAULT_SERVER / DEFAULT_PIN; cargo builds again when they change): set or
# cleared either way, so one from the environment never slips in unasked.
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
if [ $test = 0 ]; then
    # A shipping build: nothing of the build machine in the programs. Rust keeps each library's source path for its
    # error messages (/root/.cargo/registry/src/<mirror>/..., the builder's folders: the security review of
    # 2026-11-26): rewritten to cargo/..., rustup/..., queqiao/..., target/.... In a folder of its own (as Windows'
    # target\ship): with other flags than the tests' builds, a shared one would build everything again each time.
    cargo_home=${CARGO_HOME:-$HOME/.cargo}
    rustup_home=${RUSTUP_HOME:-$HOME/.rustup}
    build_dir=$target/ship
    sep=$(printf '\037')
    export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$cargo_home=cargo$sep--remap-path-prefix=$rustup_home=rustup$sep--remap-path-prefix=$build_dir=target$sep--remap-path-prefix=$ws=queqiao"
    # The C and C++ libraries keep their files' paths too (libopus' checks): the compiler rewrites them likewise.
    prefix_maps="-ffile-prefix-map=$cargo_home=cargo -ffile-prefix-map=$build_dir=target -ffile-prefix-map=$ws=queqiao"
    export CFLAGS="${CFLAGS:-} $prefix_maps" CXXFLAGS="${CXXFLAGS:-} $prefix_maps"
fi
# shellcheck disable=SC2086
(cd "$ws" && CARGO_TARGET_DIR=$build_dir QUEQIAO_VERSION=$version cargo build --release -q ${CARGO_ARGS:-} \
    -p queqiao-agent -p queqiao-viewer -p queqiao-service "${features[@]}") || fail build
unset CARGO_ENCODED_RUSTFLAGS CFLAGS CXXFLAGS
bin=$build_dir/release

mkdir -p "$out" || fail "out folder"
stage=$out/stage-$version
rm -rf "$stage" && mkdir -p "$stage" || fail stage

# The icons: each image of assets/queqiao.ico (the one Windows embeds) as hicolor/<n>x<n>/apps/queqiao.png. PNG images
# are taken as they are; 32-bit bitmaps (the small ones) are written out as PNG (Python's standard library only).
icons() {
    python3 - "$ws/assets/queqiao.ico" "$1" << 'PY'
import os, struct, sys, zlib
data = open(sys.argv[1], 'rb').read()
count = struct.unpack_from('<H', data, 4)[0]
for i in range(count):
    w, h, _, _, _, _, length, offset = struct.unpack_from('<BBBBHHII', data, 6 + 16 * i)
    w, h = w or 256, h or 256
    image = data[offset:offset + length]
    folder = os.path.join(sys.argv[2], f'{w}x{h}', 'apps')
    os.makedirs(folder, exist_ok=True)
    path = os.path.join(folder, 'queqiao.png')
    if image.startswith(b'\x89PNG'):
        open(path, 'wb').write(image)
        continue
    header = struct.unpack_from('<IiiHH', image, 0)
    if header[4] != 32:
        continue
    rows = []
    stride = w * 4
    start = header[0]
    for y in range(h):
        row = image[start + (h - 1 - y) * stride:start + (h - y) * stride]
        rgba = bytearray()
        for x in range(w):
            b, g, r, a = row[4 * x:4 * x + 4]
            rgba += bytes((r, g, b, a))
        rows.append(b'\0' + bytes(rgba))
    def chunk(kind, body):
        return struct.pack('>I', len(body)) + kind + body + struct.pack('>I', zlib.crc32(kind + body) & 0xffffffff)
    png = b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', w, h, 8, 6, 0, 0, 0))
    png += chunk(b'IDAT', zlib.compress(b''.join(rows), 9)) + chunk(b'IEND', b'')
    open(path, 'wb').write(png)
PY
}

while read -r source path mode; do
    case "$source" in ''|'#'*) continue ;; esac
    mkdir -p "$stage$(dirname "$path")"
    case "$source" in
        @queqiao-*)
            install -m "$mode" "$bin/${source#@}" "$stage$path" || fail "copy ${source#@}"
            strip --strip-unneeded "$stage$path" 2> /dev/null || true
            ;;
        @pam) install -m "$mode" "$ws/packaging/linux/pam.debian" "$stage$path" || fail pam ;;
        @icons) icons "$stage$path" || fail icons ;;
        *) install -m "$mode" "$ws/$source" "$stage$path" || fail "copy $source" ;;
    esac
done < "$ws/packaging/linux/files.txt"

# Nothing of the build machine in the programs as they ship (stripped: the symbol table, with the assembler's file
# names, is gone by then).
if [ $test = 0 ]; then
    for program in queqiao-agent queqiao-viewer queqiao-service; do
        for folder in "$HOME" "$cargo_home" "$rustup_home" "$target" "$ws"; do
            if grep -q -a -F -- "$folder/" "$stage/usr/lib/queqiao/$program"; then
                fail "$program holds the build machine's folder $folder"
            fi
        done
    done
    echo "no build machine folders in the programs"
    # The test key is never trusted by what ships (security review 2026-11-27): its private half lies on the build PC.
    test_key=$(sed -n 's/^pub const TEST_KEY: &str = "\([0-9a-f]\{64\}\)";/\1/p' "$ws/crates/queqiao-update/src/lib.rs")
    release_key=$(sed -n 's/^pub const RELEASE_KEY: &str = "\([0-9a-f]\{64\}\)";/\1/p' "$ws/crates/queqiao-update/src/lib.rs")
    [ -n "$test_key" ] && [ -n "$release_key" ] || fail "TEST_KEY or RELEASE_KEY not found in queqiao-update"
    for program in queqiao-agent queqiao-service; do
        ! grep -q -a -F -- "$test_key" "$stage/usr/lib/queqiao/$program" || fail "$program holds the test key"
        grep -q -a -F -- "$release_key" "$stage/usr/lib/queqiao/$program" || fail "$program does not hold the release key"
    done
    echo "release key: ${release_key:0:16}... (not the test key)"
fi
# The server asked for is in the programs that log in.
if [ -n "$server" ]; then
    for program in queqiao-agent queqiao-viewer; do
        grep -q -a -F -- "$server" "$stage/usr/lib/queqiao/$program" && grep -q -a -F -- "$pin" "$stage/usr/lib/queqiao/$program" \
            || fail "$program does not have the server $server built in"
    done
    echo "server built in (agent, viewer): $server"
fi

# The .deb.
deb_root=$out/deb-$version
rm -rf "$deb_root" && cp -a "$stage" "$deb_root" && mkdir -p "$deb_root/DEBIAN" || fail "deb tree"
size=$(du -sk --exclude=DEBIAN "$deb_root" | cut -f1)
cat > "$deb_root/DEBIAN/control" << EOF
Package: queqiao
Version: $version
Architecture: amd64
Maintainer: Queqiao <129141646+GuoWQ222@users.noreply.github.com>
Depends: libc6 (>= 2.35), libstdc++6, libgcc-s1, libssl3 | libssl3t64, curl, systemd
Recommends: libpulse0, libpipewire-0.3-0 | libpipewire-0.3-0t64, libxkbcommon0, libegl1, zenity, libnotify-bin, xdg-desktop-portal
Section: net
Priority: optional
Installed-Size: $size
Homepage: https://github.com/GuoWQ222/Queqiao
Description: Queqiao remote control
 Control your own devices, or help someone. The Queqiao service runs Queqiao
 for the person signed in, and lets the account's own devices use the sign-in
 and lock screens when the person allows it.
EOF
echo /etc/pam.d/queqiao > "$deb_root/DEBIAN/conffiles"
for script in postinst prerm postrm; do
    install -m 0755 "$ws/packaging/linux/deb/$script" "$deb_root/DEBIAN/$script" || fail "deb $script"
done
deb=$out/queqiao_${version}_amd64.deb
dpkg-deb --root-owner-group -Zxz --build "$deb_root" "$deb" > /dev/null || fail dpkg-deb
echo "PACKAGE_DEB $deb"

# The .rpm, where rpmbuild is.
if command -v rpmbuild > /dev/null 2>&1; then
    rpm_stage=$out/rpm-stage-$version
    rm -rf "$rpm_stage" && cp -a "$stage" "$rpm_stage" || fail "rpm tree"
    install -m 0644 "$ws/packaging/linux/pam.fedora" "$rpm_stage/etc/pam.d/queqiao" || fail "rpm pam"
    top=$out/rpmbuild
    rm -rf "$top" && mkdir -p "$top/SPECS" || fail rpmbuild
    sed -e "s|@VERSION@|$version|" -e "s|@STAGE@|$rpm_stage|" "$ws/packaging/linux/rpm/queqiao.spec.in" > "$top/SPECS/queqiao.spec"
    rpmbuild -bb --quiet --define "_topdir $top" --define "_rpmdir $out" \
        --define "_build_name_fmt %%{NAME}-%%{VERSION}-%%{RELEASE}.%%{ARCH}.rpm" "$top/SPECS/queqiao.spec" \
        > "$out/rpmbuild.log" 2>&1 || { tail -5 "$out/rpmbuild.log"; fail rpmbuild; }
    echo "PACKAGE_RPM $out/queqiao-$version-1.x86_64.rpm"
else
    echo "PACKAGE_RPM none (no rpmbuild here)"
fi
echo PACKAGE_DONE
