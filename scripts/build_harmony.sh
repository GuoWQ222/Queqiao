#!/bin/bash
# Builds the HarmonyOS app (mobile/harmony) into a HAP, as scripts/build_android.sh builds the APK: the core first
# (scripts/build_harmony_core.sh, into entry/libs/<ABI>/), then the app with hvigor (its ArkTS pages, its NAPI module
# with the native kit's CMake), against the OpenHarmony SDK of API 12. No DevEco Studio is needed.
#
# What it needs (none of it needs an account):
#   OHOS_SDK_HOME   the SDK of API 12 (ets/, js/, native/, toolchains/, previewer/), from the public OpenHarmony 5.0.0
#                   release (ohos-sdk-windows_linux-public.tar.gz, its linux/*.zip unpacked into one folder); default
#                   ~/harmony/sdk/12
#   HVIGOR_HOME     a folder with node_modules/@ohos/hvigor and @ohos/hvigor-ohos-plugin (npm install from the public
#                   registry https://repo.harmonyos.com/npm/, version 5.8.9); default ~/harmony/hvigor
#   NODE_HOME       Node.js 18; default ~/harmony/node (else the node on the PATH)
#   Java 17 or later on the PATH (the SDK's packing tool).
#
# Usage: scripts/build_harmony.sh [debug|release, default release]
#   QQ_SKIP_CORE=1   the core already in entry/libs (a build of the app's pages only)
#   QUEQIAO_DEFAULT_SERVER, QUEQIAO_DEFAULT_PIN: the server built in (a release needs them, or QUEQIAO_NO_SERVER=1;
#                    QQ_DEV=1 builds a release for tests without one)
#   QQ_SIGN=1        also sign it with the SDK's OpenHarmony test key, for an OpenHarmony device or emulator (a
#                    HarmonyOS phone takes only its developer's own signature: see docs/MOBILE.md)
# Prints HAP_BUILT <path> or HAP_FAIL <step>.
set -u
cd "$(dirname "$0")/.." || exit 1
root=$(pwd)
mode=${1:-release}
sdk=${OHOS_SDK_HOME:-$HOME/harmony/sdk/12}
hvigor=${HVIGOR_HOME:-$HOME/harmony/hvigor}
node_home=${NODE_HOME:-$HOME/harmony/node}
app=$root/mobile/harmony
log_dir=${CARGO_TARGET_DIR:-target}
mkdir -p "$log_dir"
log_dir=$(cd "$log_dir" && pwd)
[ -x "$node_home/bin/node" ] && export PATH="$node_home/bin:$PATH"
if ! command -v node > /dev/null; then echo "no Node.js (NODE_HOME)"; echo "HAP_FAIL node"; exit 1; fi
if [ ! -f "$hvigor/node_modules/@ohos/hvigor/bin/hvigor.js" ]; then
    echo "no hvigor in $hvigor (HVIGOR_HOME)"; echo "HAP_FAIL hvigor"; exit 1
fi

# A release is for people: the server built in (the login page then shows no server fields), as the Android build,
# or QUEQIAO_NO_SERVER=1 when it is meant without one (a self-hosted server).
if [ "$mode" = release ] && [ "${QUEQIAO_NO_SERVER:-0}" != 1 ] && [ "${QQ_DEV:-0}" != 1 ] \
    && { [ -z "${QUEQIAO_DEFAULT_SERVER:-}" ] || [ -z "${QUEQIAO_DEFAULT_PIN:-}" ]; }; then
    echo "a release HAP needs QUEQIAO_DEFAULT_SERVER and QUEQIAO_DEFAULT_PIN (or QUEQIAO_NO_SERVER=1; QQ_DEV=1: a test build)"
    echo "HAP_FAIL server"
    exit 1
fi

# 1. The core.
if [ "${QQ_SKIP_CORE:-0}" != 1 ]; then
    OHOS_SDK_HOME=$sdk scripts/build_harmony_core.sh "$app/entry/libs" | tail -20
    [ -f "$app/entry/libs/arm64-v8a/libqueqiao_mobile.so" ] || { echo "HAP_FAIL core"; exit 1; }
fi

# 2. Where the SDK and Node are (DevEco Studio writes the same file), and the native module's type declarations where
#    ohpm would put them (the app has no other packages, so no ohpm is needed).
printf 'sdk.dir=%s\nnodejs.dir=%s\n' "$(dirname "$sdk")" "$(dirname "$(dirname "$(command -v node)")")" > "$app/local.properties"
mkdir -p "$app/entry/oh_modules"
ln -sfn ../src/main/cpp/types/libqueqiao "$app/entry/oh_modules/libqueqiao.so"
mkdir -p "$app/oh_modules"

# 3. The HAP, with the server it is built for (common/BuildConfig.ets for the build, put back after).
config=$app/entry/src/main/ets/common/BuildConfig.ets
cp "$config" "$log_dir/BuildConfig.ets.kept"
trap 'cp "$log_dir/BuildConfig.ets.kept" "$config"' EXIT
if [ -n "${QUEQIAO_DEFAULT_SERVER:-}" ]; then
    server=${QUEQIAO_DEFAULT_SERVER//\'/} pin=${QUEQIAO_DEFAULT_PIN:-}
    sed -i "s|DEFAULT_SERVER: string = '';|DEFAULT_SERVER: string = '$server';|; s|DEFAULT_PIN: string = '';|DEFAULT_PIN: string = '${pin//\'/}';|" "$config"
fi
export OHOS_BASE_SDK_HOME=$(dirname "$sdk")
export NODE_PATH=$hvigor/node_modules
cd "$app" || exit 1
if ! node "$hvigor/node_modules/@ohos/hvigor/bin/hvigor.js" --mode module -p module=entry@default -p product=default \
    -p buildMode="$mode" assembleHap --no-daemon > "$log_dir/harmony-hap.log" 2>&1; then
    grep -E "ERROR|Error|error:" -A 6 "$log_dir/harmony-hap.log" | head -60
    echo "HAP_FAIL hvigor (log: $log_dir/harmony-hap.log)"
    exit 1
fi
hap=$(ls "$app"/entry/build/default/outputs/default/*-unsigned.hap 2> /dev/null | head -1)
[ -n "$hap" ] || { echo "HAP_FAIL no .hap"; exit 1; }

# 4. Signed with the SDK's OpenHarmony test key when asked (an OpenHarmony device or emulator only): an app certificate
#    issued by the test CA for the test key, a debug profile for com.queqiao.app, then the HAP.
if [ "${QQ_SIGN:-0}" = 1 ]; then
    lib=$sdk/toolchains/lib
    sign=$log_dir/harmony-sign
    mkdir -p "$sign"
    signed=${hap%-unsigned.hap}-signed.hap
    store=(-keystoreFile "$lib/OpenHarmony.p12" -keystorePwd 123456)
    tool=(java -jar "$lib/hap-sign-tool.jar")
    for alias in "openharmony application root ca:root.cer" "openharmony application ca:sub.cer"; do
        keytool -exportcert -rfc -keystore "$lib/OpenHarmony.p12" -storepass 123456 -storetype pkcs12 \
            -alias "${alias%%:*}" > "$sign/${alias##*:}" 2> /dev/null < /dev/null
    done
    sed 's/"bundle-name": *"[^"]*"/"bundle-name": "com.queqiao.app"/' "$lib/UnsgnedDebugProfileTemplate.json" \
        > "$sign/profile.json"
    { "${tool[@]}" generate-app-cert -keyAlias "openharmony application release" -keyPwd 123456 \
        -issuer "C=CN,O=OpenHarmony,OU=OpenHarmony Team,CN=OpenHarmony Application CA" \
        -issuerKeyAlias "openharmony application ca" -issuerKeyPwd 123456 \
        -subject "C=CN,O=OpenHarmony,OU=OpenHarmony Team,CN=OpenHarmony Application Release" -signAlg SHA256withECDSA \
        "${store[@]}" -outForm certChain -rootCaCertFile "$sign/root.cer" -subCaCertFile "$sign/sub.cer" \
        -outFile "$sign/app.pem" -validity 3650 &&
    "${tool[@]}" sign-profile -mode localSign -keyAlias "openharmony application profile release" -keyPwd 123456 \
        -profileCertFile "$lib/OpenHarmonyProfileRelease.pem" -inFile "$sign/profile.json" -signAlg SHA256withECDSA \
        "${store[@]}" -outFile "$sign/profile.p7b" &&
    "${tool[@]}" sign-app -mode localSign -keyAlias "openharmony application release" -keyPwd 123456 \
        -appCertFile "$sign/app.pem" -profileFile "$sign/profile.p7b" -inFile "$hap" -signAlg SHA256withECDSA \
        "${store[@]}" -outFile "$signed" &&
    "${tool[@]}" verify-app -inFile "$signed" -outCertChain "$sign/out.cer" -outProfile "$sign/out.p7b"; } \
        > "$sign/sign.log" 2>&1 < /dev/null || { tail -5 "$sign/sign.log"; echo "HAP_FAIL sign"; exit 1; }
    hap=$signed
fi
echo "HAP_BUILT $hap"
