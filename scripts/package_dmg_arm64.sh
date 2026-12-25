#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"
export PATH="$HOME/.cargo/bin:$PATH"

APP_NAME="Tact"
BIN_NAME="tact"
VERSION="1.0.0"
ARCH="arm64"
TARGET="aarch64-apple-darwin"

DIST_DIR="$ROOT_DIR/dist"
APP_DIR="$DIST_DIR/${APP_NAME}.app"
STAGE_DIR="$DIST_DIR/.dmg_stage_${ARCH}"
DMG_PATH="$DIST_DIR/${APP_NAME}-${VERSION}-${ARCH}.dmg"
SHA_PATH="${DMG_PATH}.sha256"
# macOS 26 and later take the icon from the catalog, earlier versions from the icns.
ICON_PATH="$ROOT_DIR/assets/AppIcon.icns"
ICON_CATALOG="$ROOT_DIR/assets/Assets.car"

echo "[1/6] Building Release binary for ${TARGET} (${ARCH})..."
if rustup target list --installed 2>/dev/null | grep -q "^${TARGET}$"; then
  cargo build --release --target "$TARGET" --bin "$BIN_NAME"
  BIN_PATH="$ROOT_DIR/target/${TARGET}/release/${BIN_NAME}"
else
  # Native Apple Silicon toolchain builds aarch64-apple-darwin by default
  cargo build --release --bin "$BIN_NAME"
  BIN_PATH="$ROOT_DIR/target/release/${BIN_NAME}"
fi

echo "[2/6] Verifying ARM64 Mach-O binary architecture..."
BIN_ARCH="$(lipo -archs "$BIN_PATH")"
echo "      Binary arch: ${BIN_ARCH} ($(du -h "$BIN_PATH" | awk '{print $1}'))"
if [[ "$BIN_ARCH" != *"arm64"* ]]; then
  echo "ERROR: Expected arm64 binary, got: ${BIN_ARCH}" >&2
  exit 1
fi

if [[ ! -f "$ICON_PATH" || ! -f "$ICON_CATALOG" ]]; then
  echo "[3/6] Generating the app icon..."
  python3 "$ROOT_DIR/assets/generate_icon.py"
else
  echo "[3/6] Using the app icon in $ROOT_DIR/assets"
fi

echo "[4/6] Assembling & signing ${APP_DIR}..."
rm -rf "$APP_DIR"
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources"
cp "$BIN_PATH" "$APP_DIR/Contents/MacOS/${BIN_NAME}"
chmod 755 "$APP_DIR/Contents/MacOS/${BIN_NAME}"
cp "$ROOT_DIR/assets/Info.plist.template" "$APP_DIR/Contents/Info.plist"
cp "$ICON_PATH" "$ICON_CATALOG" "$APP_DIR/Contents/Resources/"
# Strip extended attributes so codesign & Gatekeeper stay spotless
xattr -cr "$APP_DIR" 2>/dev/null || true
codesign --force --deep --sign - "$APP_DIR"
codesign --verify --deep --strict "$APP_DIR"

echo "[5/6] Creating compressed ARM64 DMG installer (${DMG_PATH})..."
rm -rf "$STAGE_DIR" "$DMG_PATH" "$SHA_PATH"
mkdir -p "$STAGE_DIR"
cp -R "$APP_DIR" "$STAGE_DIR/${APP_NAME}.app"
ln -s /Applications "$STAGE_DIR/Applications"
cp "$ICON_PATH" "$STAGE_DIR/.VolumeIcon.icns"

# Create temporary read-write image, set custom volume icon attribute if SetFile is present,
# then convert to final zlib-level-9 compressed UDZO read-only DMG.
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

rm -rf "$STAGE_DIR" "$RW_DMG"

echo "[6/6] Verifying DMG integrity & computing SHA-256..."
hdiutil verify "$DMG_PATH" >/dev/null
(cd "$DIST_DIR" && shasum -a 256 "$(basename "$DMG_PATH")") > "$SHA_PATH"

echo "------------------------------------------------------------"
echo "DMG ready:  $DMG_PATH"
echo "DMG size:   $(du -h "$DMG_PATH" | awk '{print $1}')"
echo "SHA-256:    $(cat "$SHA_PATH")"
echo "------------------------------------------------------------"
