#!/usr/bin/env bash
# The Linux packages are built on the oldest Ubuntu they support (2026-12-01: the packages built on Ubuntu 22.04 needed
# glibc 2.35 and OpenSSL 3, so Ubuntu 20.04 could not install or run them): an Ubuntu 20.04 root file system on the
# Linux build machine (Ubuntu 22.04 in a container without mount rights or user namespaces), entered with proot as
# scripts/noble_root_linux.sh does for 24.04. A program linked against 20.04's glibc (2.31) and libstdc++ runs on every
# later one; OpenSSL is built into the programs (scripts/package_linux.sh). The workspace, the build folder and the
# Rust toolchain (CARGO_HOME, RUSTUP_HOME) are bound in at the same paths, so commands run unchanged inside it.
# Usage (as root on the Linux build machine):
#   scripts/focal_root_linux.sh setup          the root under $FOCAL_ROOT (/tmp/focal), about 600 MB; once
#   scripts/focal_root_linux.sh run <command>  <command> inside it (bash -c), as root, the toolchain on PATH
#   scripts/focal_root_linux.sh package <scripts/package_linux.sh options>
#                                              the packages, built inside it (CARGO_TARGET_DIR: a folder of its own,
#                                              $FOCAL_TARGET, /tmp/qq_target_focal: nothing built on 22.04 is reused)
# Needs: curl, the mirrors below (MIRROR), GitHub (proot 5.5.0, as scripts/noble_root_linux.sh).
set -u
root=${FOCAL_ROOT:-/tmp/focal}
ws=$(cd "$(dirname "$0")/.." && pwd)
target=${FOCAL_TARGET:-/tmp/qq_target_focal}
cargo_home=${CARGO_HOME:-$HOME/.cargo}
rustup_home=${RUSTUP_HOME:-$HOME/.rustup}
base=https://mirrors.aliyun.com/ubuntu-cdimage/ubuntu-base/releases/20.04/release/ubuntu-base-20.04.5-base-amd64.tar.gz
# Aliyun's internal mirror: the Linux build machine runs in Aliyun, and the public one gave it 187 kB/s (2026-12-01; the
# internal one 10.8 MB/s). Elsewhere: MIRROR=<an Ubuntu mirror near you>.
archive=${MIRROR:-http://mirrors.cloud.aliyuncs.com/ubuntu/}
proot_url=https://github.com/proot-me/proot/releases/download/v5.5.0/proot
# Its SHA-256 as the release's SHA256SUMS gives it: anything else is refused.
proot_sha256=db185300a9daabbce86aca7632d8c7fdc4249f6f153171954013b70c5f491ec0
proot=$root.proot
# What the build takes (C and C++ compilers, CMake for libopus and SVT-AV1, NASM for SVT-AV1's x86 assembly, Perl for
# OpenSSL, dpkg-deb and rpmbuild for the packages), and what the programs' smoke test on 20.04 takes (an X server, a
# clock to show, Mesa, fonts).
packages=(build-essential cmake nasm pkg-config perl make python3 dpkg-dev rpm binutils file ca-certificates curl xz-utils
    xvfb x11-apps libxkbcommon0 libxkbcommon-x11-0 libegl1 libgl1 libgl1-mesa-dri libx11-xcb1 libxcursor1 libxi6
    libxrandr2 libxtst6 libpulse0 fontconfig fonts-dejavu-core procps psmisc)

inside() {
    mkdir -p "$target"
    "$proot" -r "$root" -b /proc -b /dev -b /sys -b /dev/shm -b "$ws" -b "$target" -b "$cargo_home" -b "$rustup_home" \
        -w "$ws" "$@"
}

# A command inside, as root, with only the toolchain's and the system's folders on PATH (nothing of 22.04's).
run_inside() {
    inside /usr/bin/env -i PATH="$cargo_home/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin" \
        HOME="$HOME" CARGO_HOME="$cargo_home" RUSTUP_HOME="$rustup_home" CARGO_TARGET_DIR="$target" LANG=C.UTF-8 \
        ${CARGO_ARGS:+CARGO_ARGS="$CARGO_ARGS"} /bin/bash -c "$1"
}

case "${1:-}" in
    setup)
        if ! echo "$proot_sha256  $proot" | sha256sum -c --status 2> /dev/null; then
            curl -sSL -o "$proot.new" "$proot_url" || { echo FOCAL_FAIL proot download; exit 1; }
            echo "$proot_sha256  $proot.new" | sha256sum -c --status || { echo FOCAL_FAIL proot checksum; exit 1; }
            mv -f "$proot.new" "$proot" && chmod 755 "$proot"
        fi
        if ! [ -x "$root/usr/bin/apt-get" ]; then
            mkdir -p "$root"
            [ -s "$root.tar.gz" ] || curl -s -o "$root.tar.gz" "$base" || { echo FOCAL_FAIL download; exit 1; }
            tar -xzf "$root.tar.gz" -C "$root" || { echo FOCAL_FAIL unpack; exit 1; }
        fi
        if ! [ -x "$root/usr/bin/cmake" ] || ! [ -x "$root/usr/bin/Xvfb" ] || ! [ -x "$root/usr/bin/nasm" ]; then
            cp /etc/resolv.conf "$root/etc/resolv.conf"
            cat > "$root/etc/apt/sources.list" << EOF
deb $archive focal main restricted universe
deb $archive focal-updates main restricted universe
deb $archive focal-security main restricted universe
EOF
            # apt's download sandbox (the _apt user) does not work under proot; no package may start a service here.
            echo 'APT::Sandbox::User "root";' > "$root/etc/apt/apt.conf.d/99proot"
            printf '#!/bin/sh\nexit 101\n' > "$root/usr/sbin/policy-rc.d"
            chmod 755 "$root/usr/sbin/policy-rc.d"
            apt_in() {
                inside -0 /usr/bin/env -i PATH=/usr/sbin:/usr/bin:/sbin:/bin HOME=/root DEBIAN_FRONTEND=noninteractive \
                    apt-get -q "$@"
            }
            apt_in update > "$root.apt.log" 2>&1 || { tail -5 "$root.apt.log"; echo FOCAL_FAIL apt-update; exit 1; }
            apt_in install -y --no-install-recommends "${packages[@]}" >> "$root.apt.log" 2>&1 \
                || { tail -5 "$root.apt.log"; echo FOCAL_FAIL apt-install; exit 1; }
        fi
        inside /bin/sh -c 'mkdir -p /tmp/.X11-unix && chmod 1777 /tmp /tmp/.X11-unix'
        run_inside 'ldd --version | head -1; cc --version | head -1; cmake --version | head -1; nasm -v; cargo --version' \
            || { echo FOCAL_FAIL toolchain; exit 1; }
        echo FOCAL_READY
        ;;
    run)
        shift
        run_inside "$*"
        ;;
    package)
        shift
        # A root made before a tool joined the list (NASM for SVT-AV1, 2026-12-02) lacks it until setup runs again.
        for tool in cmake nasm; do
            [ -x "$root/usr/bin/$tool" ] || { echo "FOCAL_FAIL no $tool in the root: run $0 setup first"; exit 1; }
        done
        run_inside "$(printf '%q ' bash scripts/package_linux.sh "$@")"
        ;;
    *)
        echo "usage: $0 setup | run <command> | package <options>" >&2
        exit 2
        ;;
esac
