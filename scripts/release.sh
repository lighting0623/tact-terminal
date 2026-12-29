#!/usr/bin/env bash
# Tact 一键极速发版脚本（强校验 CHANGELOG.md，杜绝漏写更新说明）
#
# 三种发版模式：
#   1. --hybrid（推荐，~3~4 分钟四端齐发，0 秒等待 GitHub macOS 排队）：
#        GITHUB_TOKEN=ghp_xxx ./scripts/release.sh 1.0.3 --hybrid
#      - 本机 Apple Silicon ~2 分钟打完 macOS arm64 + x64 DMG 并直接发布到 GitHub Release
#      - 推送附注 Tag 后，云端 prepare 节点自动识别 macOS DMG 已上传并跳过 macOS 排队，
#        仅并行构建 Windows x64 + arm64（0 排队，约 2~3 分钟热缓存自动合入同一 Release 与 latest.json）
#
#   2. --local-mac（~2 分钟仅本机直发 macOS 双架构，线上自动保留 Windows 通道）：
#        GITHUB_TOKEN=ghp_xxx ./scripts/release.sh 1.0.3 --local-mac
#
#   3. 默认全云端 Tag 发版（无需 GITHUB_TOKEN，自动校验 CHANGELOG.md 后推送 Tag）：
#        ./scripts/release.sh 1.0.3
#
#   前置要求：先在 CHANGELOG.md 顶部写好 `## v<version> (YYYY-MM-DD)` 更新说明！

set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"

REPO="${TACT_GITHUB_REPO:-lighting0623/tact-terminal}"
MODE="cloud"
SKIP_CHECK="false"

if [[ $# -lt 1 ]]; then
  echo "Usage: $0 <version> [--hybrid | --local-mac | --cloud] [--skip-check]" >&2
  exit 1
fi

VERSION="${1#v}"
shift
TAG="v${VERSION}"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --hybrid) MODE="hybrid"; shift ;;
    --local-mac) MODE="local-mac"; shift ;;
    --cloud) MODE="cloud"; shift ;;
    --skip-check) SKIP_CHECK="true"; shift ;;
    *) echo "Unknown option: $1" >&2; exit 1 ;;
  esac
done

if [[ ! "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]]; then
  echo "ERROR: 版本号格式无效: $VERSION（示例：1.0.3）" >&2
  exit 1
fi

if [[ "$MODE" != "cloud" && -z "${GITHUB_TOKEN:-}" ]]; then
  echo "ERROR: --${MODE} 模式需要环境变量 GITHUB_TOKEN（GitHub PAT，权限只需 Contents: Read and write）" >&2
  exit 1
fi

# 1. 强校验 CHANGELOG.md 必须存在当前版本的非空中文更新说明
NOTES_FILE="$(mktemp /tmp/tact_release_notes.XXXXXX)"
trap 'rm -f "$NOTES_FILE"' EXIT

python3 - "$VERSION" "$NOTES_FILE" <<'PY'
import re, sys
ver, out = sys.argv[1:3]
try:
    text = open("CHANGELOG.md", encoding="utf-8").read()
except FileNotFoundError:
    raise SystemExit("ERROR: 找不到 CHANGELOG.md")
m = re.search(rf"^##\s+v?{re.escape(ver)}\b[^\n]*\n(.*?)(?=^##\s+|\Z)", text, re.M | re.S)
if not m or not m.group(1).strip():
    raise SystemExit(
        f"ERROR: CHANGELOG.md 中未找到 `## v{ver}` 段落或内容为空！\n"
        f"请先在 CHANGELOG.md 顶部补充 v{ver} 更新说明后再发版。"
    )
open(out, "w", encoding="utf-8").write(m.group(1).strip() + "\n")
PY

echo "==> 已从 CHANGELOG.md 提取 ${TAG} 更新说明："
sed 's/^/    /' "$NOTES_FILE"

# 2. 更新 Cargo.toml 与 Cargo.lock 版本号
CURRENT_VER="$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -n 1)"
if [[ "$CURRENT_VER" != "$VERSION" ]]; then
  echo "==> 更新版本号: ${CURRENT_VER} -> ${VERSION}"
  python3 - "$VERSION" <<'PY'
import re, sys
ver = sys.argv[1]
p = "Cargo.toml"
text = open(p, encoding="utf-8").read()
updated, n = re.subn(r'(?m)^version = "[^"]+"', f'version = "{ver}"', text, count=1)
assert n == 1, "Failed to update version in Cargo.toml"
open(p, "w", encoding="utf-8").write(updated)
PY
  cargo update --workspace --offline >/dev/null 2>&1 || cargo check --workspace --quiet
fi

if [[ "$SKIP_CHECK" != "true" ]]; then
  echo "==> 快速静态校验 (cargo check --workspace)..."
  cargo check --workspace --quiet
fi

# 3. 提交版本改动并推送 main
if [[ -n "$(git status --porcelain Cargo.toml Cargo.lock CHANGELOG.md)" ]]; then
  git add Cargo.toml Cargo.lock CHANGELOG.md
  git commit -m "release: Tact ${TAG}"
fi
git push origin main

# 4. 按模式执行构建与发布
if [[ "$MODE" == "cloud" ]]; then
  echo "==> 创建附注 Tag ${TAG} 并推送触发云端四架构流水线..."
  git tag -fa "${TAG}" -F "$NOTES_FILE"
  git push --force origin "refs/tags/${TAG}"
  echo "==> 已推送 ${TAG}！查看进度: https://github.com/${REPO}/actions"
  exit 0
fi

# 本地 Apple Silicon 极速打双端 macOS DMG (~1.5~2 min)
echo "==> [本地极速构建] 打包 macOS arm64 + x64 DMG..."
VERSION="$VERSION" ./scripts/package_dmg.sh arm64
VERSION="$VERSION" ./scripts/package_dmg.sh x64

echo "==> 上传 macOS 双架构 DMG 与更新说明到 GitHub Release ${TAG}..."
TACT_GITHUB_REPO="$REPO" ./scripts/publish_github.sh "$VERSION" \
  --notes-file "$NOTES_FILE" \
  "dist/Tact-${VERSION}-macos-arm64.dmg" \
  "dist/Tact-${VERSION}-macos-x64.dmg"

if [[ "$MODE" == "local-mac" ]]; then
  echo "==> macOS ${TAG} 本地直发完成！（线上 Windows 通道已自动保留）"
  exit 0
fi

# --hybrid: 推送附注 Tag（prepare 节点检测到 macOS DMG 已存在后自动跳过 macOS，仅跑 Windows x64 + arm64 并合入同一 Release！）
echo "==> 推送附注 Tag ${TAG} 触发云端 Windows 双架构补齐（自动跳过 macOS 排队）..."
git tag -fa "${TAG}" -F "$NOTES_FILE"
git push --force origin "refs/tags/${TAG}"
echo "==> 已触发云端 Windows 双架构补齐（约 2~3 分钟热缓存自动合入 ${TAG}）：https://github.com/${REPO}/actions"
