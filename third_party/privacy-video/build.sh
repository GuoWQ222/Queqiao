#!/usr/bin/env bash
# Run alongside the verified FFmpeg release tarball, with MinGW-w64 and nasm on PATH.
set -euo pipefail
root=$PWD
export LC_ALL=C
export SOURCE_DATE_EPOCH=1767225600
printf '%s  %s\n' 8155bdaf6640bfcec206d543a152832d1737a225eb64edf7d9e4f912f0f04bac ffmpeg-8.1.4.tar.xz | sha256sum -c -
test -d ffmpeg-8.1.4 || tar xf ffmpeg-8.1.4.tar.xz
mkdir -p ffbuild
cd ffbuild
if [[ ! -e ffbuild/config.mak ]]; then
    ../ffmpeg-8.1.4/configure --enable-cross-compile --target-os=mingw32 --arch=x86_64 \
        --cross-prefix=x86_64-w64-mingw32- --disable-autodetect --disable-programs \
        --disable-doc --disable-debug --disable-network --disable-everything \
        --disable-avdevice --disable-avfilter --disable-swresample --disable-iconv \
        --enable-small --enable-static --disable-shared --enable-w32threads --disable-pthreads \
        --enable-demuxer=mov --enable-decoder=h264,hevc,vp9 --enable-parser=h264,hevc,vp9 \
        --extra-cflags="-ffunction-sections -fdata-sections -ffile-prefix-map=$root=." \
        --extra-ldflags="-static -Wl,--gc-sections,--no-insert-timestamp"
fi
make -j "${JOBS:-12}" libavformat/libavformat.a libavcodec/libavcodec.a libswscale/libswscale.a libavutil/libavutil.a
x86_64-w64-mingw32-gcc -std=c11 -Os -ffunction-sections -fdata-sections -I. -I../ffmpeg-8.1.4 \
    ../decode.c -o ../queqiao-video.exe -static -s -Wl,--gc-sections,--no-insert-timestamp \
    -Wl,--start-group libavformat/libavformat.a libavcodec/libavcodec.a libswscale/libswscale.a libavutil/libavutil.a \
    -Wl,--end-group -lm -latomic -lole32 -luser32 -lbcrypt
cd ..
x86_64-w64-mingw32-objdump -p queqiao-video.exe | grep 'DLL Name'
sha256sum queqiao-video.exe
