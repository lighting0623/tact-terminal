#!/usr/bin/env bash
# Publish Tact installers & release notes to GitHub Releases (lighting0623/tact-terminal).
# Designed for both human operators and AI agents / CI scripts — zero `gh` CLI required!
#
# Features:
#   - Auto-detects macOS arm64/x64 (.dmg) and Windows x64/arm64 (.exe) from filenames
#   - Computes SHA-256 & sizes, writes SHA256SUMS.txt and per-platform-aware latest.json
#   - Preserves other OS channels from the previous latest.json when doing single-OS releases
#     (e.g., publishing macOS v1.0.1 keeps Windows cleanly on v1.0.0 without breaking Windows clients)
#   - Creates or updates GitHub Release `v<version>` via official GitHub REST API
#
# Usage:
#   # Full or partial release via GitHub Personal Access Token (Contents: Read & write):
#   GITHUB_TOKEN="ghp_xxx" ./scripts/publish_github.sh 1.0.1 \
#     --notes "- 新增功能说明\n- 修复问题描述" \
#     dist/Tact-1.0.1-macos-arm64.dmg dist/Tact-1.0.1-macos-x64.dmg
#
#   # Generate latest.json + SHA256SUMS.txt in dist/ without uploading (for manual GitHub Web upload):
#   ./scripts/publish_github.sh 1.0.0 --stage-only --notes "- Tact v1.0.0 首个正式版本"

set -euo pipefail

REPO="${TACT_GITHUB_REPO:-lighting0623/tact-terminal}"
ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
DIST_DIR="${TACT_DIST_DIR:-$ROOT_DIR/dist}"

if [[ $# -lt 1 ]]; then
  echo "Usage: $0 <version> [--notes ...] [--notes-file ...] [--mandatory] [--stage-only] [files...]" >&2
  exit 1
fi

VERSION="${1#v}"
shift
TAG="v${VERSION}"
NOTES=""
MANDATORY="false"
STAGE_ONLY="false"
FILES=()

while [[ $# -gt 0 ]]; do
  case "$1" in
    --notes) NOTES="$2"; shift 2 ;;
    --notes-file) NOTES="$(cat "$2")"; shift 2 ;;
    --mandatory) MANDATORY="true"; shift ;;
    --stage-only) STAGE_ONLY="true"; shift ;;
    *) FILES+=("$1"); shift ;;
  esac
done

# Auto-discover version-matched installers in dist/ when no explicit files are passed.
if [[ ${#FILES[@]} -eq 0 ]]; then
  for cand in \
    "$DIST_DIR/Tact-${VERSION}-macos-arm64.dmg" \
    "$DIST_DIR/Tact-${VERSION}-macos-x64.dmg" \
    "$DIST_DIR/Tact-${VERSION}-windows-x64-setup.exe" \
    "$DIST_DIR/Tact-${VERSION}-windows-arm64-setup.exe"; do
    [[ -f "$cand" ]] && FILES+=("$cand")
  done
fi

if [[ ${#FILES[@]} -eq 0 ]]; then
  echo "ERROR: 未找到 v${VERSION} 对应的安装包，请在参数中指定文件或先构建到 ${DIST_DIR}/" >&2
  exit 1
fi

python3 - "$REPO" "$VERSION" "$TAG" "$NOTES" "$MANDATORY" "$DIST_DIR" "$STAGE_ONLY" "$ROOT_DIR" "${FILES[@]}" <<'PY'
import datetime, hashlib, json, os, re, sys, urllib.error, urllib.parse, urllib.request

repo, version, tag, notes_raw, mandatory_s, dist_dir, stage_only_s, root_dir = sys.argv[1:9]
files = sys.argv[9:]
notes = notes_raw.replace("\\n", "\n").strip()
if not notes:
    changelog = os.path.join(root_dir, "CHANGELOG.md")
    if os.path.isfile(changelog):
        text = open(changelog, encoding="utf-8").read()
        m = re.search(rf"^##\s+v?{re.escape(version)}\b[^\n]*\n(.*?)(?=^##\s+|\Z)", text, re.M | re.S)
        if m and m.group(1).strip():
            notes = m.group(1).strip()
if not notes:
    notes = f"Tact {tag} 正式版本。"
mandatory = mandatory_s == "true"
stage_only = stage_only_s == "true"
pub_date = datetime.datetime.now().astimezone().isoformat(timespec="seconds")

def infer_plat(fname: str):
    low = fname.lower()
    if low.endswith(".dmg"):
        if "arm64" in low or "aarch64" in low:
            return "darwin-aarch64", "dmg"
        if "amd64" in low or "x64" in low or "x86_64" in low:
            return "darwin-x86_64", "dmg"
    elif low.endswith(".exe"):
        if "arm64" in low or "aarch64" in low:
            return "windows-aarch64", "nsis"
        if "amd64" in low or "x64" in low or "x86_64" in low:
            return "windows-x86_64", "nsis"
    return None, None

def sha256_file(path: str) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(256 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()

# 1. Fetch existing latest.json from GitHub Releases so partial/single-OS releases preserve other OSes!
prev_platforms = {}
prev_url = f"https://github.com/{repo}/releases/latest/download/latest.json"
try:
    req = urllib.request.Request(prev_url, headers={"User-Agent": "TactPublisher/1.0"})
    with urllib.request.urlopen(req, timeout=8) as resp:
        prev = json.loads(resp.read().decode("utf-8"))
        if isinstance(prev.get("platforms"), dict):
            for k, v in prev["platforms"].items():
                if isinstance(v, dict) and v.get("url"):
                    entry = dict(v)
                    entry.setdefault("version", prev.get("version", ""))
                    entry.setdefault("pub_date", prev.get("pub_date", ""))
                    entry.setdefault("mandatory", bool(prev.get("mandatory", False)))
                    entry.setdefault("notes", prev.get("notes", ""))
                    prev_platforms[k] = entry
            print(f"==> 已读取线上旧清单，保留未变更平台通道: {sorted(prev_platforms.keys())}")
except Exception:
    pass

platforms = dict(prev_platforms)
sums_map = {}
for p_entry in prev_platforms.values():
    if p_entry.get("version") == version and p_entry.get("sha256") and p_entry.get("url"):
        sums_map[p_entry["url"].rsplit("/", 1)[-1]] = p_entry["sha256"]
upload_paths = []

for fpath in files:
    if not os.path.isfile(fpath):
        raise SystemExit(f"ERROR: 找不到文件 {fpath}")
    fname = os.path.basename(fpath)
    plat, kind = infer_plat(fname)
    if not plat:
        raise SystemExit(f"ERROR: 无法从文件名识别平台架构: {fname}")
    sha = sha256_file(fpath)
    size = os.path.getsize(fpath)
    dl_url = f"https://github.com/{repo}/releases/download/{tag}/{fname}"
    platforms[plat] = {
        "version": version,
        "pub_date": pub_date,
        "mandatory": mandatory,
        "notes": notes,
        "url": dl_url,
        "sha256": sha,
        "size": size,
        "kind": kind,
    }
    sums_map[fname] = sha
    upload_paths.append(fpath)
    print(f"  + {plat:16s} {fname} ({size:,} bytes) sha256={sha[:16]}...")

sums_lines = [f"{sha}  {fname}" for fname, sha in sorted(sums_map.items())]

manifest = {
    "version": version,
    "pub_date": pub_date,
    "mandatory": mandatory,
    "notes": notes,
    "platforms": platforms,
}

os.makedirs(dist_dir, exist_ok=True)
manifest_path = os.path.join(dist_dir, "latest.json")
sums_path = os.path.join(dist_dir, "SHA256SUMS.txt")
with open(manifest_path, "w", encoding="utf-8") as f:
    json.dump(manifest, f, ensure_ascii=False, indent=2)
    f.write("\n")
with open(sums_path, "w", encoding="utf-8") as f:
    f.write("\n".join(sums_lines) + "\n")

print(f"==> 已生成 {manifest_path}")
print(f"==> 已生成 {sums_path}")

if stage_only:
    sys.exit(0)

token = os.environ.get("GITHUB_TOKEN", "").strip()
if not token:
    raise SystemExit("ERROR: 请设置环境变量 GITHUB_TOKEN（或在参数中加 --stage-only 仅本地生成清单）")

api_headers = {
    "Authorization": f"Bearer {token}",
    "Accept": "application/vnd.github+json",
    "X-GitHub-Api-Version": "2022-11-28",
    "User-Agent": "TactPublisher/1.0",
}

def gh_json(method, url, payload=None):
    data = json.dumps(payload).encode("utf-8") if payload is not None else None
    hdrs = dict(api_headers)
    if data is not None:
        hdrs["Content-Type"] = "application/json"
    req = urllib.request.Request(url, data=data, headers=hdrs, method=method)
    with urllib.request.urlopen(req, timeout=30) as resp:
        return json.loads(resp.read().decode("utf-8"))

# 2. Get or create release for `tag`
rel = None
try:
    rel = gh_json("GET", f"https://api.github.com/repos/{repo}/releases/tags/{tag}")
    print(f"==> 复用已有 GitHub Release {tag} (id={rel['id']})，同步更新说明...")
    rel = gh_json(
        "PATCH",
        f"https://api.github.com/repos/{repo}/releases/{rel['id']}",
        {"name": f"Tact {tag}", "body": notes, "draft": False, "prerelease": False},
    )
except urllib.error.HTTPError as e:
    if e.code != 404:
        raise SystemExit(f"ERROR: 查询 GitHub Release 失败 (HTTP {e.code}): {e.read().decode(errors='replace')}")
    print(f"==> 创建新 GitHub Release {tag}...")
    rel = gh_json(
        "POST",
        f"https://api.github.com/repos/{repo}/releases",
        {
            "tag_name": tag,
            "name": f"Tact {tag}",
            "body": notes,
            "draft": False,
            "prerelease": False,
            "make_latest": "true",
        },
    )

existing_assets = {a["name"]: a["id"] for a in rel.get("assets", [])}
upload_base = rel["upload_url"].split("{", 1)[0]

all_to_upload = upload_paths + [manifest_path, sums_path]
for path in all_to_upload:
    fname = os.path.basename(path)
    if fname in existing_assets:
        del_req = urllib.request.Request(
            f"https://api.github.com/repos/{repo}/releases/assets/{existing_assets[fname]}",
            headers=api_headers,
            method="DELETE",
        )
        urllib.request.urlopen(del_req, timeout=30).read()
    size = os.path.getsize(path)
    print(f"==> 上传资产 {fname} ({size:,} bytes)...")
    up_url = f"{upload_base}?name={urllib.parse.quote(fname)}"
    hdrs = dict(api_headers)
    hdrs["Content-Type"] = "application/json" if fname.endswith(".json") else (
        "text/plain; charset=utf-8" if fname.endswith(".txt") else "application/octet-stream"
    )
    hdrs["Content-Length"] = str(size)
    with open(path, "rb") as f:
        up_req = urllib.request.Request(up_url, data=f.read(), headers=hdrs, method="POST")
        with urllib.request.urlopen(up_req, timeout=600) as resp:
            resp.read()

print(f"==> 发布完成！{rel['html_url']}")
PY
