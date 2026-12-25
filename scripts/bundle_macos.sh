#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"
export PATH="$HOME/.cargo/bin:$PATH"

APP_NAME="Tact"
BIN_NAME="tact"
APP_DIR="$ROOT_DIR/dist/${APP_NAME}.app"
# macOS 26 and later take the icon from the catalog, earlier versions from the icns.
ICON_PATH="$ROOT_DIR/assets/AppIcon.icns"
ICON_CATALOG="$ROOT_DIR/assets/Assets.car"

echo "[1/4] Building release binary..."
cargo build --release --bin "$BIN_NAME"

if [[ ! -f "$ICON_PATH" || ! -f "$ICON_CATALOG" ]]; then
  echo "[2/4] Generating the app icon..."
  python3 "$ROOT_DIR/assets/generate_icon.py"
else
  echo "[2/4] Using the app icon in $ROOT_DIR/assets"
fi

echo "[3/4] Assembling ${APP_DIR}..."
rm -rf "$APP_DIR"
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources"
cp "$ROOT_DIR/target/release/${BIN_NAME}" "$APP_DIR/Contents/MacOS/${BIN_NAME}"
chmod +x "$APP_DIR/Contents/MacOS/${BIN_NAME}"
cp "$ROOT_DIR/assets/Info.plist.template" "$APP_DIR/Contents/Info.plist"
cp "$ICON_PATH" "$ICON_CATALOG" "$APP_DIR/Contents/Resources/"

echo "[4/4] Ad-hoc signing ${APP_DIR}..."
codesign --force --deep --sign - "$APP_DIR" >/dev/null 2>&1 || true

echo "Bundle ready: $APP_DIR"
if [[ "${1:-}" == "--install" ]]; then
  echo "Installing to /Applications/${APP_NAME}.app ..."
  rm -rf "/Applications/${APP_NAME}.app"
  cp -R "$APP_DIR" "/Applications/${APP_NAME}.app"
  echo "Installed! Launch via Spotlight or: open /Applications/${APP_NAME}.app"
fi
