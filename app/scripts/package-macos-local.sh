#!/usr/bin/env bash
# Builds a native macOS `Loudnorm Live.app` bundle and `Loudnorm Live-<ver>-macos-<arch>.dmg`
# using standard Apple tools (`sips`, `iconutil`, `codesign`, `hdiutil`) without needing
# `cargo-packager` installed locally.
#
# Usage (from repository root):
#   app/scripts/package-macos-local.sh
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$ROOT"

ARCH="$(uname -m)"
if [[ "$ARCH" == "arm64" ]]; then
    TRIPLE="aarch64-apple-darwin"
    DMG_ARCH="arm64"
else
    TRIPLE="x86_64-apple-darwin"
    DMG_ARCH="x86_64"
fi

VERSION="$(awk -F'"' '/^version *= *"/ { print $2; exit }' Cargo.toml)"
APP_NAME="Loudnorm Live"
BUNDLE_ID="io.github.danshtu.loudnorm"
BIN_PATH="$ROOT/target/release/loudnorm"
ENGINE_DIR="$ROOT/engine/bin/$TRIPLE"
OUT_DIR="$ROOT/target/packages"
APP_DIR="$OUT_DIR/$APP_NAME.app"
DMG_PATH="$OUT_DIR/Loudnorm-Live-$VERSION-macos-$DMG_ARCH.dmg"

if [[ ! -x "$BIN_PATH" ]]; then
    echo "Building release binary (loudnorm-app)..."
    cargo build --release -p loudnorm-app
fi

for sidecar in ffmpeg ffprobe; do
    if [[ ! -x "$ENGINE_DIR/$sidecar" ]]; then
        echo "Missing $ENGINE_DIR/$sidecar — run 'cargo xtask fetch-engine' first." >&2
        exit 1
    fi
done

rm -rf "$APP_DIR" "$DMG_PATH"
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources/LICENSES"

# 1. Main executable + bundled FFmpeg/FFprobe sidecars (covered by bundle signature)
cp "$BIN_PATH" "$APP_DIR/Contents/MacOS/loudnorm"
cp "$ENGINE_DIR/ffmpeg" "$APP_DIR/Contents/MacOS/ffmpeg"
cp "$ENGINE_DIR/ffprobe" "$APP_DIR/Contents/MacOS/ffprobe"
chmod +x "$APP_DIR/Contents/MacOS/loudnorm" "$APP_DIR/Contents/MacOS/ffmpeg" "$APP_DIR/Contents/MacOS/ffprobe"

# 2. Generate AppIcon.icns from app/packaging/icons/512x512.png
ICON_TMP="$(mktemp -d /tmp/loudnorm-icon.XXXXXX)"
ICONSET="$ICON_TMP/AppIcon.iconset"
mkdir -p "$ICONSET"
SRC_ICON="$ROOT/app/packaging/icons/512x512.png"
sips -z 16 16     "$SRC_ICON" --out "$ICONSET/icon_16x16.png"      >/dev/null
sips -z 32 32     "$SRC_ICON" --out "$ICONSET/icon_16x16@2x.png"   >/dev/null
sips -z 32 32     "$SRC_ICON" --out "$ICONSET/icon_32x32.png"      >/dev/null
sips -z 64 64     "$SRC_ICON" --out "$ICONSET/icon_32x32@2x.png"   >/dev/null
sips -z 128 128   "$SRC_ICON" --out "$ICONSET/icon_128x128.png"    >/dev/null
sips -z 256 256   "$SRC_ICON" --out "$ICONSET/icon_128x128@2x.png" >/dev/null
sips -z 256 256   "$SRC_ICON" --out "$ICONSET/icon_256x256.png"    >/dev/null
sips -z 512 512   "$SRC_ICON" --out "$ICONSET/icon_256x256@2x.png" >/dev/null
cp "$SRC_ICON"                      "$ICONSET/icon_512x512.png"
sips -z 1024 1024 "$SRC_ICON" --out "$ICONSET/icon_512x512@2x.png" >/dev/null
iconutil -c icns "$ICONSET" -o "$APP_DIR/Contents/Resources/AppIcon.icns"
rm -rf "$ICON_TMP"

# 3. License notices
cp -R "$ROOT/engine/LICENSES/." "$APP_DIR/Contents/Resources/LICENSES/"
cp "$ROOT/THIRD-PARTY-LICENSES.txt" "$APP_DIR/Contents/Resources/THIRD-PARTY-LICENSES.txt"

# 4. Complete Info.plist including .loudnormset Finder package UTI (`03` §5)
cat > "$APP_DIR/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>en</string>
    <key>CFBundleDisplayName</key>
    <string>$APP_NAME</string>
    <key>CFBundleExecutable</key>
    <string>loudnorm</string>
    <key>CFBundleIconFile</key>
    <string>AppIcon</string>
    <key>CFBundleIdentifier</key>
    <string>$BUNDLE_ID</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>$APP_NAME</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>$VERSION</string>
    <key>CFBundleVersion</key>
    <string>$VERSION</string>
    <key>LSApplicationCategoryType</key>
    <string>public.app-category.music</string>
    <key>LSMinimumSystemVersion</key>
    <string>13.0</string>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>CFBundleDocumentTypes</key>
    <array>
        <dict>
            <key>CFBundleTypeName</key>
            <string>Loudnorm Live Set</string>
            <key>CFBundleTypeRole</key>
            <string>Editor</string>
            <key>LSHandlerRank</key>
            <string>Owner</string>
            <key>LSTypeIsPackage</key>
            <true/>
            <key>LSItemContentTypes</key>
            <array>
                <string>io.github.danshtu.loudnorm.set</string>
            </array>
        </dict>
    </array>
    <key>UTExportedTypeDeclarations</key>
    <array>
        <dict>
            <key>UTTypeIdentifier</key>
            <string>io.github.danshtu.loudnorm.set</string>
            <key>UTTypeDescription</key>
            <string>Loudnorm Live Set</string>
            <key>UTTypeConformsTo</key>
            <array>
                <string>com.apple.package</string>
                <string>public.composite-content</string>
            </array>
            <key>UTTypeTagSpecification</key>
            <dict>
                <key>public.filename-extension</key>
                <array>
                    <string>loudnormset</string>
                </array>
            </dict>
        </dict>
    </array>
</dict>
</plist>
EOF

# 5. Ad-hoc sign bundled engine sidecars and the .app bundle (D-10)
codesign --force -s - "$APP_DIR/Contents/MacOS/ffmpeg"
codesign --force -s - "$APP_DIR/Contents/MacOS/ffprobe"
codesign --force --deep -s - "$APP_DIR"
codesign --verify --deep --strict "$APP_DIR"

# 6. Build compressed .dmg with Applications drag-install link
STAGING="$(mktemp -d /tmp/loudnorm-dmg.XXXXXX)"
trap 'rm -rf "$STAGING"' EXIT
cp -R "$APP_DIR" "$STAGING/"
ln -s /Applications "$STAGING/Applications"
hdiutil create -volname "$APP_NAME" -srcfolder "$STAGING" -ov -format UDZO "$DMG_PATH" >/dev/null

echo "Built macOS app bundle: $APP_DIR"
echo "Built macOS disk image: $DMG_PATH"
