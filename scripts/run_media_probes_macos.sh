#!/usr/bin/env bash
# The macOS media probe (crates/queqiao-codec/examples/mac_media_probe.rs) for every encoder/decoder combination, as
# scripts\run_codec_probes.ps1 does on Windows: the main screen captured (ScreenCaptureKit), encoded and decoded again,
# with frames, rates, sizes and times reported; then the same scaled down on the GPU, in H.265 where the hardware makes
# it, and on a test picture without capture. Prints each report and MEDIA_PROBES_PASS or MEDIA_PROBES_FAIL <runs>.
# Needs the Screen Recording permission for the shell that runs it (System Settings > Privacy & Security > Screen &
# System Audio Recording; on a CI runner, its TCC database): without it the capture runs report the permission
# missing and use the test picture instead (capture=auto), so the codecs are still checked.
# Usage: scripts/run_media_probes_macos.sh [seconds] (CARGO_TARGET_DIR is taken from the environment).
set -u
cd "$(dirname "$0")/.." || exit 1
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$PWD/target}
seconds=${1:-5}
cargo build -q --release -p queqiao-codec --example mac_media_probe || { echo "MEDIA_PROBES_FAIL build"; exit 1; }
probe="$CARGO_TARGET_DIR/release/examples/mac_media_probe"
failed=()
run() {
    local name=$1 force=$2
    shift 2
    echo "=== $name"
    QUEQIAO_FORCE=$force "$probe" "seconds=$seconds" "$@" 2>&1 || failed+=("$name")
}
run "VideoToolbox encode, VideoToolbox decode" ""
run "VideoToolbox encode, OpenH264 decode" "decode:software"
run "OpenH264 encode, VideoToolbox decode" "encode:software"
run "OpenH264 encode and decode" "encode:software,decode:software"
run "scaled to 1280x720 on the GPU" "" limit=1280x720
run "H.265" "" codec=h265
run "test picture (no capture)" "" capture=synthetic
if [ ${#failed[@]} -eq 0 ]; then
    echo "MEDIA_PROBES_PASS"
else
    echo "MEDIA_PROBES_FAIL ${failed[*]}"
    exit 1
fi
