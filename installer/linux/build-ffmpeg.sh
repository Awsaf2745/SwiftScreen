#!/bin/sh
# Builds the small FFmpeg that is shipped inside the packages: H.264 only, as
# shared libraries, under the LGPL. Usage: build-ffmpeg.sh <install folder>
set -eu
prefix=$1
version=8.1.4
sum=8155bdaf6640bfcec206d543a152832d1737a225eb64edf7d9e4f912f0f04bac
# Headers from 2021, so that NVIDIA drivers from 470 on are enough.
headers=n11.1.5.3
if [ -f "$prefix/.done-$version" ]; then exit 0; fi
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
curl -fsSL -o ffmpeg.tar.xz "https://ffmpeg.org/releases/ffmpeg-$version.tar.xz"
echo "$sum  ffmpeg.tar.xz" | sha256sum -c -
tar xf ffmpeg.tar.xz
git clone -q --depth 1 --branch "$headers" https://github.com/FFmpeg/nv-codec-headers.git
make -s -C nv-codec-headers install PREFIX="$prefix"
cd "ffmpeg-$version"
export PKG_CONFIG_PATH="$prefix/lib/pkgconfig"
./configure --prefix="$prefix" --disable-static --enable-shared --disable-autodetect \
    --disable-programs --disable-doc --disable-everything --disable-avformat --disable-avfilter \
    --disable-avdevice --disable-swscale --disable-swresample --disable-network \
    --enable-libdrm --enable-vaapi --enable-ffnvcodec --enable-nvenc --enable-nvdec --enable-libopenh264 \
    --enable-decoder=h264 --enable-parser=h264 --enable-hwaccel=h264_vaapi,h264_nvdec \
    --enable-encoder=h264_nvenc,h264_vaapi,libopenh264 || { tail -40 ffbuild/config.log; exit 1; }
make -s -j"$(nproc)"
make -s install
for want in CONFIG_H264_VAAPI_HWACCEL CONFIG_H264_NVDEC_HWACCEL CONFIG_H264_NVENC_ENCODER CONFIG_H264_VAAPI_ENCODER CONFIG_LIBOPENH264_ENCODER; do
    grep -q "#define $want 1" config_components.h || { echo "$want is missing from the build"; exit 1; }
done
cp COPYING.LGPLv2.1 "$prefix/"
cp ../ffmpeg.tar.xz "$prefix/ffmpeg-$version.tar.xz" # offered along with the packages
touch "$prefix/.done-$version"
