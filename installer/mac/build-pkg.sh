#!/bin/bash
# Packs both apps as .pkg installers into dist/, for Apple and Intel processors.
# Run on a Mac after building for both:
#   cargo build --release --target aarch64-apple-darwin --target x86_64-apple-darwin
# SIGN_APP and SIGN_PKG may name "Developer ID" certificates in the keychain, for
# the apps and for the installers. Without them macOS asks more questions.
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -1)
bin=${CARGO_TARGET_DIR:-$root/target}
out=$root/dist
oldest=12.3
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
mkdir -p "$out"

pack() {
    local kind=$1 name=$2 after=$3
    local id=org.swiftscreen.$kind exe=swiftscreen-$kind d=$work/$kind s f
    local app="$d/root/$name.app"
    mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$d/scripts" "$d/text" "$d/AppIcon.iconset"
    lipo -create "$bin/aarch64-apple-darwin/release/$exe" "$bin/x86_64-apple-darwin/release/$exe" -output "$app/Contents/MacOS/$exe"
    for s in 16 32 128 256 512; do
        sips -z $s $s "$root/assets/$kind-mac.png" --out "$d/AppIcon.iconset/icon_${s}x$s.png" >/dev/null
        sips -z $((s * 2)) $((s * 2)) "$root/assets/$kind-mac.png" --out "$d/AppIcon.iconset/icon_${s}x$s@2x.png" >/dev/null
    done
    iconutil -c icns "$d/AppIcon.iconset" -o "$app/Contents/Resources/AppIcon.icns"
    printf 'APPL????' > "$app/Contents/PkgInfo"
    cp "$root/THIRD-PARTY.txt" "$app/Contents/Resources/Licenses.txt"
    cat > "$app/Contents/Info.plist" <<XML
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key><string>en</string>
    <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
    <key>CFBundleIdentifier</key><string>$id</string>
    <key>CFBundleName</key><string>$name</string>
    <key>CFBundleDisplayName</key><string>$name</string>
    <key>CFBundleExecutable</key><string>$exe</string>
    <key>CFBundleIconFile</key><string>AppIcon</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>CFBundleSupportedPlatforms</key><array><string>MacOSX</string></array>
    <key>LSApplicationCategoryType</key><string>public.app-category.utilities</string>
    <key>LSMinimumSystemVersion</key><string>$oldest</string>
    <key>LSUIElement</key><true/>
    <key>NSHighResolutionCapable</key><true/>
    <key>NSSupportsAutomaticGraphicsSwitching</key><true/>
    <key>NSLocalNetworkUsageDescription</key>
    <string>SwiftScreen shows one computer's screen on another one in your network.</string>
</dict>
</plist>
XML
    plutil -lint -s "$app/Contents/Info.plist"
    if [ -n "${SIGN_APP:-}" ]; then
        codesign --force --options runtime --timestamp --sign "$SIGN_APP" "$app"
    else
        codesign --force --sign - "$app"
    fi
    codesign --verify --strict "$app"

    for f in preinstall postinstall; do
        sed -e "s/@NAME@/$name/g" -e "s/@EXE@/$exe/g" -e "s/@ID@/$id/g" "$root/installer/mac/$f" > "$d/scripts/$f"
        chmod 755 "$d/scripts/$f"
    done
    # Always goes to Applications, even if there is a copy somewhere else.
    pkgbuild --analyze --root "$d/root" "$d/parts.plist" >/dev/null
    /usr/libexec/PlistBuddy -c "Set :0:BundleIsRelocatable false" "$d/parts.plist"
    pkgbuild --root "$d/root" --component-plist "$d/parts.plist" --scripts "$d/scripts" --install-location /Applications \
        --identifier "$id.pkg" --version "$version" "$d/$kind.pkg" >/dev/null

    cat > "$d/text/conclusion.html" <<HTML
<!DOCTYPE html>
<html><head><meta charset="utf-8"><style>
:root { color-scheme: light dark }
body { font: 13px/1.5 -apple-system, sans-serif }
</style></head><body>$after</body></html>
HTML
    cat > "$d/distribution.xml" <<XML
<?xml version="1.0" encoding="utf-8"?>
<installer-gui-script minSpecVersion="2">
    <title>$name</title>
    <options customize="never" require-scripts="false" hostArchitectures="arm64,x86_64"/>
    <domains enable_anywhere="false" enable_currentUserHome="false" enable_localSystem="true"/>
    <volume-check><allowed-os-versions><os-version min="$oldest"/></allowed-os-versions></volume-check>
    <conclusion file="conclusion.html" mime-type="text/html"/>
    <choices-outline><line choice="app"/></choices-outline>
    <choice id="app" title="$name"><pkg-ref id="$id.pkg"/></choice>
    <pkg-ref id="$id.pkg" version="$version">$kind.pkg</pkg-ref>
</installer-gui-script>
XML
    local file="$out/${name// /-}-$version.pkg"
    productbuild --distribution "$d/distribution.xml" --package-path "$d" --resources "$d/text" ${SIGN_PKG:+--sign "$SIGN_PKG"} "$file" >/dev/null
    ls -l "$file"
}

pack host "SwiftScreen Host" "<p><b>SwiftScreen Host is open now.</b> It is in your Applications folder and in the menu bar.</p>
<p>One step is left: macOS shows its screen to other apps only if you allow it. The app's window has a button for that.</p>
<p>If macOS asks whether the app may find devices on your local network, choose Allow. The other computer couldn't show anything otherwise.</p>"
pack client "SwiftScreen Client" "<p><b>SwiftScreen Client is open now.</b> It is in your Applications folder and in the menu bar.</p>
<p>If macOS asks whether the app may find devices on your local network, choose Allow. It couldn't find the other computer otherwise.</p>"
