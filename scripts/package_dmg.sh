#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"
export PATH="$HOME/.cargo/bin:$PATH"

APP_NAME="Tact"
BIN_NAME="tact"
CARGO_VER="$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -n 1)"
VERSION="${VERSION:-${CARGO_VER:-1.0.0}}"
VERSION="${VERSION#v}"
ARCH="${1:-arm64}"

case "$ARCH" in
  arm64|aarch64)
    ARCH="arm64"
    TARGET="aarch64-apple-darwin"
    EXPECTED_LIPO="arm64"
    ;;
  x64|x86_64|amd64)
    ARCH="x64"
    TARGET="x86_64-apple-darwin"
    EXPECTED_LIPO="x86_64"
    ;;
  *)
    echo "Usage: $0 [arm64|x64]" >&2
    exit 1
    ;;
esac

DIST_DIR="$ROOT_DIR/dist"
BUILD_APP_DIR="$DIST_DIR/.app_stage_${ARCH}/${APP_NAME}.app"
STAGE_DIR="$DIST_DIR/.dmg_stage_${ARCH}"
DMG_PATH="$DIST_DIR/${APP_NAME}-${VERSION}-macos-${ARCH}.dmg"
SHA_PATH="${DMG_PATH}.sha256"
ICON_PATH="$ROOT_DIR/assets/AppIcon.icns"
ICON_CATALOG="$ROOT_DIR/assets/Assets.car"

if ! rustup target list --installed 2>/dev/null | grep -q "^${TARGET}$"; then
  echo "[0/6] Installing Rust target ${TARGET}..."
  rustup target add "$TARGET"
fi

echo "[1/6] Building Release binary for ${TARGET} (${ARCH})..."
cargo build --release --target "$TARGET" --bin "$BIN_NAME"
BIN_PATH="$ROOT_DIR/target/${TARGET}/release/${BIN_NAME}"

echo "[2/6] Verifying ${EXPECTED_LIPO} Mach-O binary architecture..."
BIN_ARCH="$(lipo -archs "$BIN_PATH")"
echo "      Binary arch: ${BIN_ARCH} ($(du -h "$BIN_PATH" | awk '{print $1}'))"
if [[ "$BIN_ARCH" != "$EXPECTED_LIPO" ]]; then
  echo "ERROR: Expected ${EXPECTED_LIPO} binary, got: ${BIN_ARCH}" >&2
  exit 1
fi

if [[ ! -f "$ICON_PATH" || ! -f "$ICON_CATALOG" ]]; then
  echo "[3/6] Generating the app icon..."
  python3 "$ROOT_DIR/assets/generate_icon.py"
else
  echo "[3/6] Using the app icon in $ROOT_DIR/assets"
fi

echo "[4/6] Assembling & signing ${APP_NAME}.app (${ARCH})..."
rm -rf "$DIST_DIR/.app_stage_${ARCH}"
mkdir -p "$BUILD_APP_DIR/Contents/MacOS" "$BUILD_APP_DIR/Contents/Resources"
cp "$BIN_PATH" "$BUILD_APP_DIR/Contents/MacOS/${BIN_NAME}"
chmod 755 "$BUILD_APP_DIR/Contents/MacOS/${BIN_NAME}"
cp "$ROOT_DIR/assets/Info.plist.template" "$BUILD_APP_DIR/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString ${VERSION}" "$BUILD_APP_DIR/Contents/Info.plist" 2>/dev/null || true
cp "$ICON_PATH" "$ICON_CATALOG" "$BUILD_APP_DIR/Contents/Resources/"
xattr -cr "$BUILD_APP_DIR" 2>/dev/null || true
codesign --force --deep --sign - "$BUILD_APP_DIR"
codesign --verify --deep --strict "$BUILD_APP_DIR"

# Keep dist/Tact.app updated with the host-native arm64 bundle
if [[ "$ARCH" == "arm64" ]]; then
  rm -rf "$DIST_DIR/${APP_NAME}.app"
  cp -R "$BUILD_APP_DIR" "$DIST_DIR/${APP_NAME}.app"
fi

echo "[5/6] Creating compressed ${ARCH} DMG installer (${DMG_PATH})..."
rm -rf "$STAGE_DIR" "$DMG_PATH" "$SHA_PATH"
mkdir -p "$STAGE_DIR"
cp -R "$BUILD_APP_DIR" "$STAGE_DIR/${APP_NAME}.app"
ln -s /Applications "$STAGE_DIR/Applications"
cp "$ICON_PATH" "$STAGE_DIR/.VolumeIcon.icns"

RW_DMG="$DIST_DIR/.${APP_NAME}-${VERSION}-${ARCH}-rw.dmg"
rm -f "$RW_DMG"
hdiutil create \
  -volname "$APP_NAME" \
  -srcfolder "$STAGE_DIR" \
  -ov \
  -format UDRW \
  -fs HFS+ \
  "$RW_DMG" >/dev/null

if command -v SetFile >/dev/null 2>&1; then
  MOUNT_POINT="$(mktemp -d /tmp/tact_dmg_mnt.XXXXXX)"
  if hdiutil attach -nobrowse -readwrite -mountpoint "$MOUNT_POINT" "$RW_DMG" >/dev/null 2>&1; then
    SetFile -c icnC "$MOUNT_POINT/.VolumeIcon.icns" 2>/dev/null || true
    SetFile -a C "$MOUNT_POINT" 2>/dev/null || true
    hdiutil detach "$MOUNT_POINT" >/dev/null 2>&1 || hdiutil detach -force "$MOUNT_POINT" >/dev/null 2>&1 || true
  fi
  rmdir "$MOUNT_POINT" 2>/dev/null || true
fi

hdiutil convert "$RW_DMG" \
  -format UDZO \
  -imagekey zlib-level=9 \
  -ov \
  -o "$DMG_PATH" >/dev/null

rm -rf "$STAGE_DIR" "$RW_DMG" "$DIST_DIR/.app_stage_${ARCH}"

echo "[6/6] Verifying DMG integrity & computing SHA-256..."
hdiutil verify "$DMG_PATH" >/dev/null
(cd "$DIST_DIR" && shasum -a 256 "$(basename "$DMG_PATH")") > "$SHA_PATH"

echo "------------------------------------------------------------"
echo "DMG ready:  $DMG_PATH"
echo "DMG size:   $(du -h "$DMG_PATH" | awk '{print $1}')"
echo "SHA-256:    $(cat "$SHA_PATH")"
echo "------------------------------------------------------------"
