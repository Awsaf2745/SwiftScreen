#!/bin/sh
# Packs both apps as .deb files into dist/. Run on Debian or Ubuntu after
# `cargo build --release`. Usage: build-deb.sh <FFmpeg folder>
set -eu
ffmpeg=$1
root=$(cd "$(dirname "$0")/../.." && pwd)
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -1)
arch=$(dpkg --print-architecture)
bin=${CARGO_TARGET_DIR:-$root/target}/release
out=$root/dist
mkdir -p "$out"

pack() {
    kind=$1 name=$2 summary=$3 about=$4 extra=$5
    id=swiftscreen-$kind
    d=$(mktemp -d)
    lib=$d/usr/lib/$id
    mkdir -p "$d/DEBIAN" "$lib" "$d/usr/bin" "$d/usr/share/applications" "$d/usr/share/doc/$id"
    install -m755 "$bin/$id" "$lib/$id"
    # FFmpeg and OpenH264 come along, because their versions differ between distributions.
    cp -L "$ffmpeg"/lib/libavcodec.so.?? "$ffmpeg"/lib/libavutil.so.?? "$lib/"
    h264=$(ldd "$ffmpeg"/lib/libavcodec.so | sed -n 's/.*\(libopenh264[^ ]*\) => \([^ ]*\).*/\2/p')
    cp -L "$h264" "$lib/$(basename "$h264")"
    chmod 644 "$lib"/*.so*
    strip --strip-unneeded "$lib"/*.so*
    ln -s "../lib/$id/$id" "$d/usr/bin/$id"
    if [ "$kind" = host ]; then
        install -m755 "$bin/swiftscreen-connector" "$lib/"
        install -Dm644 "$root/installer/linux/org.swiftscreen.connector.policy" "$d/usr/share/polkit-1/actions/org.swiftscreen.connector.policy"
        install -Dm644 "$root/installer/linux/ufw-profile" "$d/etc/ufw/applications.d/swiftscreen-host"
        echo /etc/ufw/applications.d/swiftscreen-host > "$d/DEBIAN/conffiles"
    fi
    for s in 16 24 32 48 64 128 256; do
        i=$d/usr/share/icons/hicolor/${s}x$s/apps
        mkdir -p "$i"
        if [ "$s" = 256 ]; then cp "$root/assets/$kind.png" "$i/$id.png"; else convert "$root/assets/$kind.png" -resize "${s}x$s" "$i/$id.png"; fi
        chmod 644 "$i/$id.png"
    done
    cat > "$d/usr/share/applications/$id.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=$name
Comment=$summary
Exec=$id
Icon=$id
Terminal=false
Categories=Network;RemoteAccess;
Keywords=screen;monitor;display;second;
StartupWMClass=$id
EOF
    cat > "$d/usr/share/doc/$id/copyright" <<EOF
SwiftScreen is distributed under the MIT license.

This package contains unmodified builds of
FFmpeg (libavcodec, libavutil), https://ffmpeg.org, LGPL 2.1 or later; the text
is in /usr/share/common-licenses/LGPL-2.1. Source: the release named in
installer/linux/build-ffmpeg.sh of SwiftScreen, together with its build options.
You may replace the libraries in /usr/lib/$id with your own builds.
OpenH264, https://github.com/cisco/openh264, BSD 2-clause,
Copyright (c) 2013 Cisco Systems. All rights reserved.
EOF
    # Works out which packages the programs need from what they link to.
    mkdir -p "$d/debian"
    printf 'Source: swiftscreen\n\nPackage: %s\nArchitecture: %s\n' "$id" "$arch" > "$d/debian/control"
    deps=$(cd "$d" && dpkg-shlibdeps -O --ignore-missing-info -xlibopenh264-6 -l"$lib" "$lib/$id" "$lib"/*.so* 2>/dev/null | sed -n 's/^shlibs:Depends=//p')
    rm -r "$d/debian"
    [ -n "$deps" ] || { echo "couldn't work out the dependencies"; exit 1; }
    cat > "$d/DEBIAN/control" <<EOF
Package: $id
Version: $version
Architecture: $arch
Maintainer: SwiftScreen <swiftscreen@localhost>
Installed-Size: $(du -sk "$d/usr" | cut -f1)
Depends: $deps, va-driver-all | va-driver, fonts-dejavu-core | fonts-noto-core | fonts-ubuntu | ttf-mscorefonts-installer$extra
Recommends: libnotify-bin, xdg-utils
Section: net
Priority: optional
Description: $summary
 $about
EOF
    # An app that is running keeps its old files, so ask it to make way.
    cat > "$d/DEBIAN/prerm" <<EOF
#!/bin/sh
pkill -TERM -x -f "(/usr/(lib/$id|bin)/)?$id( .*)?" 2>/dev/null || true
exit 0
EOF
    chmod 755 "$d/DEBIAN/prerm"
    find "$d" -type d -exec chmod 755 {} +
    dpkg-deb --root-owner-group -Zxz --build "$d" "$out/${id}_${version}_$arch.deb"
    rm -r "$d"
}

pack host "SwiftScreen Host" "Extend this desktop onto another PC's screen" \
    "Install this on the PC whose desktop you want to extend. The other PC needs SwiftScreen Client, on Linux, Windows or macOS." \
    ", pkexec | policykit-1"
pack client "SwiftScreen Client" "Use this PC as a second screen for another one" \
    "Install this on the PC that will be the extra screen. The other PC needs SwiftScreen Host, on Linux, Windows or macOS." ""
(cd "$out" && sha256sum ./*.deb > SHA256SUMS-linux.txt)
ls -l "$out"
