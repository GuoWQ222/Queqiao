#!/bin/bash
# Builds the mobile core (crates/queqiao-mobile) for HarmonyOS NEXT, as scripts/build_mobile_core.sh does for Android:
# libqueqiao_mobile.so for arm64-v8a (phones, tablets, HarmonyOS PCs) and x86_64 (the emulator), with the OpenHarmony
# SDK's native kit (its clang, the sysroot of API 12) and CMake for libopus (the kit's toolchain file). The app's NAPI
# module (mobile/harmony/entry/src/main/cpp) links against it, and the HAP carries both.
#
# Rust names these targets aarch64-unknown-linux-ohos and x86_64-unknown-linux-ohos: target_os "linux" with
# target_env "ohos". The core reports the platform "harmonyos" (queqiao-account's platform()), and nothing of desktop
# Linux (the keyring over D-Bus, PAM, X11, PipeWire, uinput) is built for it.
#
# Usage: scripts/build_harmony_core.sh [out folder, default mobile/harmony/entry/libs]
#   OHOS_SDK_HOME: the SDK of one API level (holding native/, ets/, ...), default ~/harmony/sdk/12
#   QQ_HARMONY_ABIS: the ABIs to build, default "arm64-v8a x86_64"
# Prints CORE_BUILT <folder> or CORE_FAIL <target>.
set -u
cd "$(dirname "$0")/.." || exit 1
sdk=${OHOS_SDK_HOME:-$HOME/harmony/sdk/12}
native=$sdk/native
if [ ! -x "$native/llvm/bin/clang" ]; then
    echo "no OpenHarmony native kit in $native (set OHOS_SDK_HOME)"
    echo "CORE_FAIL sdk"
    exit 1
fi
target_dir=${CARGO_TARGET_DIR:-target}
mkdir -p "$target_dir"
target_dir=$(cd "$target_dir" && pwd)
out=${1:-mobile/harmony/entry/libs}
bin=$native/llvm/bin
# The kit's CMake (libopus) and its clang wrappers (--target, --sysroot) first.
export PATH="$native/build-tools/cmake/bin:$bin:$PATH"
export CMAKE=$native/build-tools/cmake/bin/cmake
abis=${QQ_HARMONY_ABIS:-arm64-v8a x86_64}
for abi in $abis; do
    case $abi in
        arm64-v8a) target=aarch64-unknown-linux-ohos ;;
        x86_64) target=x86_64-unknown-linux-ohos ;;
        *) echo "unknown ABI $abi"; echo "CORE_FAIL $abi"; exit 1 ;;
    esac
    var=$(echo "$target" | tr 'a-z-' 'A-Z_')
    clang=$bin/$target-clang
    # The kit's toolchain file builds for arm64-v8a unless told: one per ABI that says which.
    toolchain=$target_dir/ohos-$abi.toolchain.cmake
    printf 'set(OHOS_ARCH %s)\nset(OHOS_PLATFORM OHOS)\ninclude(%s)\n' "$abi" "$native/build/cmake/ohos.toolchain.cmake" > "$toolchain"
    export "CMAKE_TOOLCHAIN_FILE_${target//-/_}=$toolchain"
    export "CC_${target//-/_}=$clang"
    export "CXX_${target//-/_}=$clang++"
    export "AR_${target//-/_}=$bin/llvm-ar"
    export "RANLIB_${target//-/_}=$bin/llvm-ranlib"
    export "CARGO_TARGET_${var}_LINKER=$clang"
    # A name of its own in the library (DT_SONAME): the NAPI module that links against it then needs
    # "libqueqiao_mobile.so", which the system finds next to it in the app.
    export "CARGO_TARGET_${var}_RUSTFLAGS=-C link-arg=-Wl,-soname,libqueqiao_mobile.so"
    if ! cargo build --release -p queqiao-mobile --target "$target" > "$target_dir/harmony-$target.log" 2>&1; then
        grep -E "^error|error:" -A 8 "$target_dir/harmony-$target.log" | head -40
        echo "CORE_FAIL $target"
        exit 1
    fi
    mkdir -p "$out/$abi"
    cp "$target_dir/$target/release/libqueqiao_mobile.so" "$out/$abi/"
    "$bin/llvm-strip" --strip-unneeded "$out/$abi/libqueqiao_mobile.so" 2> /dev/null || true
done
echo "CORE_BUILT $out"
