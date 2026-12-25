#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"
export PATH="$HOME/.cargo/bin:/opt/homebrew/opt/llvm/bin:/opt/homebrew/opt/lld/bin:/opt/homebrew/bin:$PATH"

APP_NAME="Tact"
BIN_NAME="tact"
VERSION="${VERSION:-1.0.0}"
TARGET="${TARGET:-x86_64-pc-windows-msvc}"
case "$TARGET" in
  x86_64-pc-windows-msvc)  ARCH="x64" ;;
  aarch64-pc-windows-msvc) ARCH="arm64" ;;
  *)                       ARCH="$TARGET" ;;
esac

DIST_DIR="$ROOT_DIR/dist"
STAGE_DIR="$DIST_DIR/${APP_NAME}-${VERSION}-${ARCH}-windows"
ZIP_PATH="$DIST_DIR/${APP_NAME}-${VERSION}-${ARCH}-portable.zip"
SHA_PATH="${ZIP_PATH}.sha256"

echo "[1/5] Checking Windows cross-compilation toolchain (${TARGET})..."
if ! command -v cargo-xwin >/dev/null 2>&1; then
  echo "ERROR: cargo-xwin not found. Install via: cargo install cargo-xwin --locked" >&2
  exit 1
fi
if ! rustup target list --installed 2>/dev/null | grep -q "^${TARGET}$"; then
  echo "      Installing Rust target ${TARGET}..."
  rustup target add "$TARGET"
fi

# The shaders can only be compiled on Windows, so the ones from a build there are used.
# They belong to exactly one version of the library.
SHADER_VERSION="$(awk '/^name = "gpui_renderer_d3d11"$/ { getline; gsub(/version = |"/, ""); print }' Cargo.lock)"
export GPUI_SHADERS_DIR="${GPUI_SHADERS_DIR:-$ROOT_DIR/assets/windows-shaders/$SHADER_VERSION}"
if [[ ! -f "$GPUI_SHADERS_DIR/quad_vs.cso" ]]; then
  echo "ERROR: No compiled shaders for gpui_renderer_d3d11 $SHADER_VERSION in $GPUI_SHADERS_DIR" >&2
  echo "       Run 'cargo build --release' once on Windows, then copy the *.cso files from" >&2
  echo "       target/release/build/gpui_renderer_d3d11-*/out into that folder." >&2
  exit 1
fi

echo "[2/5] Cross-compiling Release binary (${TARGET})..."
cargo xwin build --release --target "$TARGET" --bin "$BIN_NAME"

BIN_PATH="$ROOT_DIR/target/${TARGET}/release/${BIN_NAME}.exe"
if [[ ! -f "$BIN_PATH" ]]; then
  echo "ERROR: Expected binary not found at $BIN_PATH" >&2
  exit 1
fi

echo "[3/5] Verifying Windows PE executable format..."
FILE_INFO="$(file "$BIN_PATH")"
echo "      $FILE_INFO ($(du -h "$BIN_PATH" | awk '{print $1}'))"
if [[ "$FILE_INFO" != *"PE32+"* && "$FILE_INFO" != *"MS Windows"* ]]; then
  echo "ERROR: Output does not look like a Windows PE64 binary: $FILE_INFO" >&2
  exit 1
fi

echo "[4/5] Staging portable bundle (${STAGE_DIR})..."
rm -rf "$STAGE_DIR" "$ZIP_PATH" "$SHA_PATH"
mkdir -p "$STAGE_DIR"
cp "$BIN_PATH" "$STAGE_DIR/${BIN_NAME}.exe"
cp "$ROOT_DIR/assets/AppIcon.ico" "$STAGE_DIR/AppIcon.ico"

cat > "$STAGE_DIR/README.txt" <<'EOF'
Tact — 高性能块状终端与运维工作台 (Windows 便携版)
=====================================================

使用说明：
1. 双击运行 tact.exe 即可启动（Direct3D 11 + DirectWrite GPU 渲染，无需安装额外运行库）。
2. 默认自动检测系统已安装的 PowerShell 7 (pwsh) / Windows PowerShell / Git Bash / WSL / cmd，
   可在「偏好设置 -> 终端与编辑器 -> 默认 Shell」中随时切换。
3. 支持自定义本地壁纸、背景模糊与全窗口通透模式（「偏好设置 -> 外观与主题 -> 背景与壁纸」）。
4. Windows 默认快捷键：
   - 命令面板：Ctrl+Shift+K
   - 新建/关闭标签页：Ctrl+Shift+T / Ctrl+Shift+W
   - 切换标签页：Ctrl+Alt+← / →，或 Ctrl+1 ~ Ctrl+9
   - 工作区全景：Alt+S（连按切换，松开进入）
   - 复制 / 粘贴：Ctrl+Shift+C / Ctrl+Shift+V；选中内容后 Ctrl+C 也是复制，没有选中时是中断命令
   - 命令输入框：Ctrl+V 粘贴，Ctrl+X 剪切，Ctrl+A 全选，Ctrl+Z / Ctrl+Y 撤销与重做，Ctrl+← / → 按词移动
   - 偏好设置：Ctrl+,
5. MCP 接入（Claude Desktop / Cursor 等）：
   将命令指向 tact.exe 并传入参数 --mcp-stdio 即可直接桥接本地与 SSH 会话。
6. 数据目录：
   配置与加密保险库存放在 %APPDATA%\my-terminal\ 目录下。
EOF

echo "[5/5] Creating ZIP archive & SHA-256 checksum..."
(cd "$DIST_DIR" && zip -r -q -9 "$(basename "$ZIP_PATH")" "$(basename "$STAGE_DIR")")
(cd "$DIST_DIR" && shasum -a 256 "$(basename "$ZIP_PATH")") > "$SHA_PATH"

echo "------------------------------------------------------------"
echo "Windows Portable Ready: $ZIP_PATH"
echo "Archive Size:           $(du -h "$ZIP_PATH" | awk '{print $1}')"
echo "Binary Size:            $(du -h "$BIN_PATH" | awk '{print $1}')"
echo "SHA-256:                $(cat "$SHA_PATH")"
echo "------------------------------------------------------------"
