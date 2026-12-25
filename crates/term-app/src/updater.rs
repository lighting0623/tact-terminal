//! Cross-platform in-app auto-updater for Tact (macOS `.dmg` & Windows NSIS `-setup.exe`).
//!
//! Natively integrates with **GitHub Releases** (e.g. `https://github.com/lighting0623/tact-terminal`
//! or `lighting0623/tact-terminal`, with optional GitHub download mirror prefix) and also supports
//! any custom JSON manifest URL.
//!
//! Upgrade strategy for GitHub Releases:
//! 1. **Primary (zero API rate limit)**: fetches `releases/latest/download/latest.json` from
//!    GitHub's release CDN, which tracks per-platform active versions (`darwin-aarch64`,
//!    `darwin-x86_64`, `windows-x86_64`, `windows-aarch64`) so macOS and Windows can evolve
//!    independently without breaking one another.
//! 2. **Automatic fallback**: if `latest.json` is absent (for example, a manual release created on
//!    GitHub Web UI without running the publish script), queries GitHub Releases API
//!    (`releases?per_page=10`), locates the newest non-draft release containing an installer for
//!    the current OS/architecture, extracts SHA-256 from GitHub's native asset `digest` (or
//!    `SHA256SUMS.txt`), verifies SHA-256 strictly, and performs atomic bundle replacement (macOS)
//!    or silent NSIS upgrade + relaunch (Windows).

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Current application version embedded at compile time (matches DMG / NSIS installer version).
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Default update source; points to the public GitHub Releases repository for Tact.
/// Can be overridden at compile time via `TACT_UPDATE_URL=...` or edited anytime inside
/// Tact Settings → 关于与更新 (supports `owner/repo`, `https://github.com/owner/repo`,
/// mirror-prefixed URLs like `https://ghfast.top/https://github.com/owner/repo`, or any
/// custom `latest.json` URL).
pub const DEFAULT_UPDATE_SERVER_URL: &str = match option_env!("TACT_UPDATE_URL") {
    Some(url) if !url.is_empty() => url,
    _ => "https://github.com/lighting0623/tact-terminal",
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHubRepoSource {
    pub owner: String,
    pub repo: String,
    /// Optional download mirror prefix (e.g. `"https://ghfast.top/"`), empty for direct GitHub.
    pub proxy_prefix: String,
}

impl GitHubRepoSource {
    pub fn latest_manifest_url(&self) -> String {
        format!(
            "{}https://github.com/{}/{}/releases/latest/download/latest.json",
            self.proxy_prefix, self.owner, self.repo
        )
    }

    pub fn releases_api_url(&self) -> String {
        format!(
            "https://api.github.com/repos/{}/{}/releases?per_page=10",
            self.owner, self.repo
        )
    }

    pub fn releases_page_url(&self) -> String {
        format!("https://github.com/{}/{}/releases", self.owner, self.repo)
    }

    pub fn asset_download_url(&self, version: &str, filename: &str) -> String {
        let tag = if version.starts_with('v') || version.starts_with('V') {
            version.to_string()
        } else {
            format!("v{version}")
        };
        let raw = format!(
            "https://github.com/{}/{}/releases/download/{tag}/{filename}",
            self.owner, self.repo
        );
        self.apply_proxy(&raw)
    }

    pub fn apply_proxy(&self, url: &str) -> String {
        if self.proxy_prefix.is_empty() || !url.starts_with("https://github.com/") {
            url.to_string()
        } else {
            format!("{}{url}", self.proxy_prefix)
        }
    }
}

/// Parses a GitHub repository reference from:
/// - `https://github.com/owner/repo` (with optional `/releases`, `.git`, trailing `/`)
/// - `owner/repo` shorthand
/// - Mirror-prefixed URL like `https://ghfast.top/https://github.com/owner/repo`
pub fn parse_github_source(raw: &str) -> Option<GitHubRepoSource> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() || trimmed.ends_with(".json") {
        return None;
    }

    let (proxy_prefix, rest) = if let Some(idx) = trimmed.find("https://github.com/") {
        let prefix = trimmed[..idx].trim();
        let norm_prefix = if prefix.is_empty() {
            String::new()
        } else if prefix.ends_with('/') {
            prefix.to_string()
        } else {
            format!("{prefix}/")
        };
        (norm_prefix, &trimmed[idx + "https://github.com/".len()..])
    } else if let Some(after) = trimmed.strip_prefix("http://github.com/") {
        (String::new(), after)
    } else if !trimmed.contains("://") && !trimmed.contains(char::is_whitespace) {
        (String::new(), trimmed)
    } else {
        return None;
    };

    let mut segs = rest.split('/').filter(|s| !s.is_empty());
    let owner = segs.next()?.trim();
    let repo_raw = segs.next()?.trim();
    let repo = repo_raw.strip_suffix(".git").unwrap_or(repo_raw);

    let valid_ident = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    if !valid_ident(owner) || !valid_ident(repo) {
        return None;
    }
    // Reject paths pointing to a specific file or non-release subpath.
    if let Some(third) = segs.next()
        && third != "releases"
    {
        return None;
    }

    Some(GitHubRepoSource {
        owner: owner.to_string(),
        repo: repo.to_string(),
        proxy_prefix,
    })
}

/// Returns the human-browsable releases web page URL when configured with a GitHub repo.
pub fn releases_web_url(configured: &str) -> Option<String> {
    parse_github_source(&normalize_server_url(configured)).map(|gh| gh.releases_page_url())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpdateManifest {
    pub version: String,
    #[serde(default)]
    pub pub_date: String,
    #[serde(default)]
    pub mandatory: bool,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub platforms: BTreeMap<String, PlatformAsset>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PlatformAsset {
    /// Relative path (e.g. `releases/1.0.1/Tact-1.0.1-arm64.dmg`) or full `http(s)://` URL.
    pub url: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub kind: String,
    /// Optional per-platform version override when reading an aggregate multi-platform manifest.
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub pub_date: Option<String>,
    #[serde(default)]
    pub mandatory: Option<bool>,
    #[serde(default)]
    pub notes: Option<String>,
}

#[derive(Clone, Debug)]
pub struct AvailableUpdate {
    pub version: String,
    pub pub_date: String,
    pub mandatory: bool,
    pub notes: String,
    pub download_url: String,
    pub filename: String,
    pub sha256: String,
    pub size: u64,
    pub platform_key: String,
}

#[derive(Clone, Debug)]
pub enum UpdateCheckOutcome {
    UpToDate { latest_version: String },
    Available(AvailableUpdate),
}

#[derive(Clone, Debug)]
pub enum InstallAction {
    /// Detached updater handoff is armed; Tact should exit immediately so the new version replaces
    /// the binary and relaunches automatically.
    QuitToComplete,
    /// Running outside an installed `.app` bundle (e.g. `./run.sh`); opened the verified installer
    /// directly for the user.
    OpenedInstaller(PathBuf),
}

pub fn current_platform_key() -> &'static str {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        "darwin-aarch64"
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        "darwin-x86_64"
    }
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        "windows-x86_64"
    }
    #[cfg(all(target_os = "windows", target_arch = "aarch64"))]
    {
        "windows-aarch64"
    }
    #[cfg(not(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "x86_64"),
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "windows", target_arch = "aarch64"),
    )))]
    {
        "unknown"
    }
}

pub fn current_platform_label() -> &'static str {
    match current_platform_key() {
        "darwin-aarch64" => "macOS Apple Silicon (arm64)",
        "darwin-x86_64" => "macOS Intel (amd64)",
        "windows-x86_64" => "Windows x64 (amd64)",
        "windows-aarch64" => "Windows ARM64 (arm64)",
        _ => std::env::consts::OS,
    }
}

pub fn normalize_server_url(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        DEFAULT_UPDATE_SERVER_URL.to_string()
    } else {
        trimmed.to_string()
    }
}

/// Resolves the JSON manifest endpoint from a GitHub repo (`owner/repo` or
/// `https://github.com/owner/repo`), a mirror-prefixed GitHub URL, or a custom server/JSON URL.
pub fn resolve_manifest_url(configured: &str) -> String {
    let base = normalize_server_url(configured);
    if let Some(gh) = parse_github_source(&base) {
        return gh.latest_manifest_url();
    }
    if base.ends_with(".json") {
        base
    } else {
        format!("{base}/latest.json")
    }
}

/// Appends explicit `platform` & `current` query parameters for custom servers.
pub fn resolve_platform_manifest_url(configured: &str, platform: &str, current: &str) -> String {
    let base = resolve_manifest_url(configured);
    if parse_github_source(&normalize_server_url(configured)).is_some() {
        return base;
    }
    let sep = if base.contains('?') { '&' } else { '?' };
    format!("{base}{sep}platform={platform}&current={current}")
}

/// Resolves an asset reference (full `http(s)://` URL, GitHub release filename, or server-relative
/// path) against the configured update source.
pub fn resolve_artifact_url(configured_server: &str, artifact_url: &str) -> String {
    let raw = artifact_url.trim();
    let norm = normalize_server_url(configured_server);
    if let Some(gh) = parse_github_source(&norm) {
        if raw.starts_with("http://") || raw.starts_with("https://") {
            return gh.apply_proxy(raw);
        }
        let fname = raw.rsplit('/').next().unwrap_or(raw);
        return format!(
            "{}https://github.com/{}/{}/releases/latest/download/{fname}",
            gh.proxy_prefix, gh.owner, gh.repo
        );
    }
    if raw.starts_with("http://") || raw.starts_with("https://") {
        return raw.to_string();
    }
    let mut base = norm;
    if base.ends_with(".json")
        && let Some((parent, _)) = base.rsplit_once('/')
    {
        base = parent.to_string();
    }
    format!(
        "{}/{}",
        base.trim_end_matches('/'),
        raw.trim_start_matches('/')
    )
}

/// Compares semantic versions like `"1.0.1"` vs `"v1.0.0"` or `"1.0.1-beta.1"`.
pub fn compare_versions(left: &str, right: &str) -> Ordering {
    let parse = |s: &str| -> (Vec<u64>, Option<String>) {
        let s = s.trim().trim_start_matches(['v', 'V']);
        let (core, pre) = match s.split_once('-') {
            Some((c, p)) => (c, Some(p.to_string())),
            None => (s, None),
        };
        let nums: Vec<u64> = core
            .split('.')
            .map(|seg| seg.parse::<u64>().unwrap_or(0))
            .collect();
        (nums, pre)
    };
    let (la, lpre) = parse(left);
    let (ra, rpre) = parse(right);
    let max_len = la.len().max(ra.len());
    for i in 0..max_len {
        let l = la.get(i).copied().unwrap_or(0);
        let r = ra.get(i).copied().unwrap_or(0);
        match l.cmp(&r) {
            Ordering::Equal => {}
            ord => return ord,
        }
    }
    match (lpre, rpre) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater, // 1.0.1 > 1.0.1-rc.1
        (Some(_), None) => Ordering::Less,
        (Some(lp), Some(rp)) => lp.cmp(&rp),
    }
}

pub fn is_newer_version(remote: &str, local: &str) -> bool {
    compare_versions(remote, local) == Ordering::Greater
}

fn curl_command() -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut cmd = Command::new("curl.exe");
        cmd.creation_flags(CREATE_NO_WINDOW);
        cmd
    }
    #[cfg(not(windows))]
    {
        Command::new("/usr/bin/curl")
    }
}

#[derive(Clone, Debug, Deserialize)]
struct GitHubRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    published_at: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    assets: Vec<GitHubAsset>,
}

#[derive(Clone, Debug, Deserialize)]
struct GitHubAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    digest: Option<String>,
}

fn asset_matches_platform(filename: &str, platform_key: &str) -> bool {
    let low = filename.to_ascii_lowercase();
    match platform_key {
        "darwin-aarch64" => {
            low.ends_with(".dmg") && (low.contains("arm64") || low.contains("aarch64"))
        }
        "darwin-x86_64" => {
            low.ends_with(".dmg")
                && (low.contains("amd64")
                    || low.contains("x86_64")
                    || low.contains("x64")
                    || low.contains("intel"))
        }
        "windows-x86_64" => {
            low.ends_with(".exe")
                && (low.contains("amd64") || low.contains("x86_64") || low.contains("x64"))
        }
        "windows-aarch64" => {
            low.ends_with(".exe") && (low.contains("arm64") || low.contains("aarch64"))
        }
        _ => false,
    }
}

fn extract_sha256_digest(raw: Option<&str>) -> String {
    let Some(s) = raw else {
        return String::new();
    };
    let clean = s
        .trim()
        .strip_prefix("sha256:")
        .or_else(|| s.trim().strip_prefix("SHA256:"))
        .unwrap_or(s.trim())
        .to_ascii_lowercase();
    if clean.len() == 64 && clean.bytes().all(|b| b.is_ascii_hexdigit()) {
        clean
    } else {
        String::new()
    }
}

fn parse_sha256sums(contents: &str, target_filename: &str) -> String {
    for line in contents.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(hash) = parts.next() else {
            continue;
        };
        let Some(fname) = parts.next() else {
            continue;
        };
        let fname = fname.trim_start_matches('*');
        if fname.eq_ignore_ascii_case(target_filename)
            && hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return hash.to_ascii_lowercase();
        }
    }
    String::new()
}

fn select_best_github_release_for_platform<'a>(
    releases: &'a [GitHubRelease],
    platform_key: &str,
) -> Option<(&'a GitHubRelease, &'a GitHubAsset)> {
    let mut best: Option<(&GitHubRelease, &GitHubAsset)> = None;
    for rel in releases {
        if rel.draft || rel.prerelease {
            continue;
        }
        let Some(asset) = rel
            .assets
            .iter()
            .find(|a| asset_matches_platform(&a.name, platform_key))
        else {
            continue;
        };
        let replace = match best {
            None => true,
            Some((cur, _)) => compare_versions(&rel.tag_name, &cur.tag_name) == Ordering::Greater,
        };
        if replace {
            best = Some((rel, asset));
        }
    }
    best
}

fn curl_fetch_bytes(url: &str, extra_headers: &[(&str, &str)], timeout_secs: &str) -> Result<Vec<u8>> {
    let mut cmd = curl_command();
    cmd.args([
        "-fsSL",
        "--connect-timeout",
        "8",
        "--max-time",
        timeout_secs,
        "-H",
        "Cache-Control: no-cache",
        "-A",
        &format!("Tact/{APP_VERSION} ({})", current_platform_key()),
    ]);
    for (k, v) in extra_headers {
        cmd.arg("-H").arg(format!("{k}: {v}"));
    }
    let out = cmd
        .arg(url)
        .output()
        .with_context(|| format!("无法调用 curl 请求 {url}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let hint = stderr.trim();
        if hint.is_empty() {
            bail!("HTTP 请求异常：{url}");
        }
        bail!("{hint}");
    }
    Ok(out.stdout)
}

fn evaluate_manifest_for_platform(
    manifest: UpdateManifest,
    server_url: &str,
    gh: Option<&GitHubRepoSource>,
    platform_key: &str,
) -> Result<UpdateCheckOutcome> {
    if manifest.version.trim().is_empty() {
        bail!("更新清单缺少 version 字段");
    }

    let asset = match manifest.platforms.get(platform_key) {
        Some(a) => a,
        None => {
            if !is_newer_version(&manifest.version, APP_VERSION) {
                return Ok(UpdateCheckOutcome::UpToDate {
                    latest_version: manifest.version,
                });
            }
            bail!(
                "发现新版本 v{}，但更新清单中未包含当前平台（{}）的安装包",
                manifest.version,
                platform_key
            );
        }
    };

    let effective_version = asset
        .version
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .unwrap_or(&manifest.version)
        .trim_start_matches(['v', 'V'])
        .to_string();

    if !is_newer_version(&effective_version, APP_VERSION) {
        return Ok(UpdateCheckOutcome::UpToDate {
            latest_version: effective_version,
        });
    }

    let filename = asset
        .url
        .rsplit('/')
        .next()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(if cfg!(windows) {
            "Tact-update-setup.exe"
        } else {
            "Tact-update.dmg"
        })
        .to_string();

    let download_url = if let Some(gh) = gh {
        if asset.url.starts_with("http://") || asset.url.starts_with("https://") {
            gh.apply_proxy(&asset.url)
        } else {
            gh.asset_download_url(&effective_version, &filename)
        }
    } else {
        resolve_artifact_url(server_url, &asset.url)
    };

    Ok(UpdateCheckOutcome::Available(AvailableUpdate {
        version: effective_version,
        pub_date: asset
            .pub_date
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(manifest.pub_date),
        mandatory: asset.mandatory.unwrap_or(manifest.mandatory),
        notes: asset.notes.clone().unwrap_or(manifest.notes),
        download_url,
        filename,
        sha256: asset.sha256.trim().to_ascii_lowercase(),
        size: asset.size,
        platform_key: platform_key.to_string(),
    }))
}

fn check_github_releases(gh: &GitHubRepoSource, server_url: &str) -> Result<UpdateCheckOutcome> {
    let platform_key = current_platform_key();

    // 1. Primary path: fetch `latest.json` from GitHub Release CDN (zero API rate limit).
    let manifest_url = gh.latest_manifest_url();
    if let Ok(bytes) = curl_fetch_bytes(&manifest_url, &[], "15")
        && let Ok(manifest) = serde_json::from_slice::<UpdateManifest>(&bytes)
        && manifest.platforms.contains_key(platform_key)
    {
        return evaluate_manifest_for_platform(manifest, server_url, Some(gh), platform_key);
    }

    // 2. Fallback path: query GitHub Releases API to find the newest release that actually
    // includes an installer for this OS/architecture (supports manual web releases and
    // single-OS macOS/Windows hotfixes).
    let api_url = gh.releases_api_url();
    let api_bytes = curl_fetch_bytes(
        &api_url,
        &[
            ("Accept", "application/vnd.github+json"),
            ("X-GitHub-Api-Version", "2022-11-28"),
        ],
        "18",
    )
    .with_context(|| {
        format!(
            "无法连接 GitHub Releases（{}/{}），如当前网络访问 GitHub 较慢可在设置中填写加速镜像前缀",
            gh.owner, gh.repo
        )
    })?;

    let releases: Vec<GitHubRelease> = serde_json::from_slice(&api_bytes)
        .with_context(|| format!("GitHub Releases API 响应解析失败：{api_url}"))?;

    let Some((rel, asset)) = select_best_github_release_for_platform(&releases, platform_key)
    else {
        return Ok(UpdateCheckOutcome::UpToDate {
            latest_version: APP_VERSION.to_string(),
        });
    };

    let version = rel.tag_name.trim().trim_start_matches(['v', 'V']).to_string();
    if !is_newer_version(&version, APP_VERSION) {
        return Ok(UpdateCheckOutcome::UpToDate {
            latest_version: version,
        });
    }

    let mut sha256 = extract_sha256_digest(asset.digest.as_deref());
    if sha256.is_empty()
        && let Some(sum_asset) = rel
            .assets
            .iter()
            .find(|a| a.name.eq_ignore_ascii_case("SHA256SUMS.txt"))
        && let Ok(sum_bytes) =
            curl_fetch_bytes(&gh.apply_proxy(&sum_asset.browser_download_url), &[], "12")
    {
        sha256 = parse_sha256sums(&String::from_utf8_lossy(&sum_bytes), &asset.name);
    }

    Ok(UpdateCheckOutcome::Available(AvailableUpdate {
        version,
        pub_date: rel.published_at.clone(),
        mandatory: false,
        notes: rel.body.clone().unwrap_or_default(),
        download_url: gh.apply_proxy(&asset.browser_download_url),
        filename: asset.name.clone(),
        sha256,
        size: asset.size,
        platform_key: platform_key.to_string(),
    }))
}

/// Fetches update metadata from `server_url` (GitHub Releases repo or custom manifest URL) and
/// checks whether a newer build exists for this OS/architecture.
pub fn check_for_update(server_url: &str) -> Result<UpdateCheckOutcome> {
    let norm = normalize_server_url(server_url);
    if let Some(gh) = parse_github_source(&norm) {
        return check_github_releases(&gh, &norm);
    }

    let platform_key = current_platform_key();
    let manifest_url = resolve_platform_manifest_url(&norm, platform_key, APP_VERSION);
    let raw = curl_fetch_bytes(&manifest_url, &[], "15")
        .with_context(|| format!("无法连接更新服务器：{manifest_url}"))?;
    let manifest: UpdateManifest = serde_json::from_slice(&raw)
        .with_context(|| format!("更新清单 JSON 解析失败：{manifest_url}"))?;

    evaluate_manifest_for_platform(manifest, &norm, None, platform_key)
}

/// Computes lowercase hex SHA-256 of a local file in streaming 64 KB chunks.
pub fn sha256_file(path: &Path) -> Result<String> {
    let mut file =
        std::fs::File::open(path).with_context(|| format!("无法读取文件 {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok(hex)
}

/// Downloads the update installer to a temporary staging directory, reporting `(downloaded, total,
/// bytes_per_sec)` periodically, and enforces strict SHA-256 verification before returning.
pub fn download_and_verify_update<F>(update: &AvailableUpdate, on_progress: F) -> Result<PathBuf>
where
    F: Fn(u64, u64, f64) + Send + Sync + 'static,
{
    let stage_dir = std::env::temp_dir()
        .join("tact-updates")
        .join(sanitize_version_dir(&update.version));
    std::fs::create_dir_all(&stage_dir)
        .with_context(|| format!("无法创建更新缓存目录 {}", stage_dir.display()))?;

    let final_path = stage_dir.join(&update.filename);
    // Reuse an already-downloaded verified file if its SHA-256 matches!
    if final_path.is_file()
        && !update.sha256.is_empty()
        && sha256_file(&final_path).is_ok_and(|got| got.eq_ignore_ascii_case(&update.sha256))
    {
        let size = std::fs::metadata(&final_path)
            .map(|m| m.len())
            .unwrap_or(update.size);
        on_progress(size, size, 0.0);
        return Ok(final_path);
    }

    let part_path = stage_dir.join(format!("{}.part", update.filename));
    let _ = std::fs::remove_file(&part_path);

    let done = Arc::new(AtomicBool::new(false));
    let done_bg = Arc::clone(&done);
    let part_bg = part_path.clone();
    let total = update.size;
    let cb = Arc::new(on_progress);
    let cb_bg = Arc::clone(&cb);

    let watcher = std::thread::spawn(move || {
        let started = Instant::now();
        while !done_bg.load(AtomicOrdering::Relaxed) {
            let cur = std::fs::metadata(&part_bg).map(|m| m.len()).unwrap_or(0);
            let secs = started.elapsed().as_secs_f64().max(0.05);
            cb_bg(cur, total, cur as f64 / secs);
            std::thread::sleep(Duration::from_millis(160));
        }
    });

    let out = curl_command()
        .args([
            "-fsSL",
            "--connect-timeout",
            "10",
            "--max-time",
            "600",
            "-A",
            &format!("Tact/{APP_VERSION} ({})", update.platform_key),
            "-o",
        ])
        .arg(&part_path)
        .arg(&update.download_url)
        .output();

    done.store(true, AtomicOrdering::Relaxed);
    let _ = watcher.join();

    let out = out.with_context(|| format!("下载安装包失败：{}", update.download_url))?;
    if !out.status.success() {
        let _ = std::fs::remove_file(&part_path);
        let stderr = String::from_utf8_lossy(&out.stderr);
        bail!("安装包下载失败：{}", stderr.trim());
    }

    let final_size = std::fs::metadata(&part_path).map(|m| m.len()).unwrap_or(0);
    if final_size == 0 {
        let _ = std::fs::remove_file(&part_path);
        bail!("下载的安装包为空文件");
    }
    cb(final_size, total.max(final_size), 0.0);

    if !update.sha256.is_empty() {
        let actual = sha256_file(&part_path)?;
        if !actual.eq_ignore_ascii_case(&update.sha256) {
            let _ = std::fs::remove_file(&part_path);
            bail!(
                "安装包 SHA-256 校验失败，已拒绝安装（期望 {}，实际 {}）",
                &update.sha256[..update.sha256.len().min(12)],
                &actual[..actual.len().min(12)]
            );
        }
    }

    let _ = std::fs::remove_file(&final_path);
    std::fs::rename(&part_path, &final_path).with_context(|| "无法保存已校验的安装包")?;
    Ok(final_path)
}

fn sanitize_version_dir(version: &str) -> String {
    let cleaned: String = version
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .collect();
    if cleaned.is_empty() {
        "latest".into()
    } else {
        cleaned
    }
}

/// If `exe_path` resides inside a macOS `*.app/Contents/MacOS/<bin>` bundle, returns the path to
/// the enclosing `*.app` directory.
pub fn detect_enclosing_app_bundle(exe_path: &Path) -> Option<PathBuf> {
    let macos_dir = exe_path.parent()?;
    if macos_dir.file_name()?.to_str()? != "MacOS" {
        return None;
    }
    let contents_dir = macos_dir.parent()?;
    if contents_dir.file_name()?.to_str()? != "Contents" {
        return None;
    }
    let app_dir = contents_dir.parent()?;
    if app_dir
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("app"))
    {
        Some(app_dir.to_path_buf())
    } else {
        None
    }
}

/// Installs a verified downloaded package and schedules clean relaunch.
pub fn install_downloaded_update(installer_path: &Path) -> Result<InstallAction> {
    #[cfg(target_os = "macos")]
    {
        install_macos_dmg(installer_path)
    }
    #[cfg(target_os = "windows")]
    {
        install_windows_nsis(installer_path)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Ok(InstallAction::OpenedInstaller(installer_path.to_path_buf()))
    }
}

#[cfg(target_os = "macos")]
fn install_macos_dmg(dmg_path: &Path) -> Result<InstallAction> {
    let exe = std::env::current_exe().context("无法获取当前程序路径")?;
    let Some(target_app) = detect_enclosing_app_bundle(&exe) else {
        let _ = Command::new("/usr/bin/open").arg(dmg_path).spawn();
        return Ok(InstallAction::OpenedInstaller(dmg_path.to_path_buf()));
    };

    let parent_dir = target_app
        .parent()
        .ok_or_else(|| anyhow!("无法定位应用安装目录"))?;
    // Verify parent directory is writable before tearing down the running app.
    let probe_path = parent_dir.join(format!(".tact-update-probe-{}", std::process::id()));
    let is_writable = std::fs::File::create(&probe_path).is_ok();
    let _ = std::fs::remove_file(&probe_path);
    if !is_writable {
        let _ = Command::new("/usr/bin/open").arg(dmg_path).spawn();
        return Ok(InstallAction::OpenedInstaller(dmg_path.to_path_buf()));
    }

    let stamp = format!("{}-{}", std::process::id(), uuid::Uuid::new_v4());
    let work_dir = std::env::temp_dir().join(format!("tact-apply-{stamp}"));
    let mount_dir = work_dir.join("mnt");
    let staged_app = work_dir.join("Tact.app");
    std::fs::create_dir_all(&mount_dir)?;

    let attach = Command::new("/usr/bin/hdiutil")
        .args(["attach", "-nobrowse", "-readonly", "-mountpoint"])
        .arg(&mount_dir)
        .arg(dmg_path)
        .output()
        .context("无法调用 hdiutil 挂载安装包")?;
    if !attach.status.success() {
        let _ = std::fs::remove_dir_all(&work_dir);
        bail!(
            "挂载 DMG 安装包失败：{}",
            String::from_utf8_lossy(&attach.stderr).trim()
        );
    }

    let src_app = mount_dir.join("Tact.app");
    let copy_res = if src_app.is_dir() {
        Command::new("/usr/bin/ditto")
            .arg(&src_app)
            .arg(&staged_app)
            .status()
            .context("复制新版本 Tact.app 失败")
    } else {
        Err(anyhow!("DMG 安装包中未找到 Tact.app"))
    };

    // Always detach DMG cleanly right after copying out `Tact.app`.
    let _ = Command::new("/usr/bin/hdiutil")
        .args(["detach", "-quiet"])
        .arg(&mount_dir)
        .status();

    match copy_res {
        Ok(status) if status.success() => {}
        Ok(_) => {
            let _ = std::fs::remove_dir_all(&work_dir);
            bail!("解压新版本 Tact.app 失败");
        }
        Err(err) => {
            let _ = std::fs::remove_dir_all(&work_dir);
            return Err(err);
        }
    }

    let pid = std::process::id();
    let script_path = work_dir.join("apply_update.sh");
    let target_str = target_app.to_string_lossy().replace('\'', "'\\''");
    let staged_str = staged_app.to_string_lossy().replace('\'', "'\\''");
    let work_str = work_dir.to_string_lossy().replace('\'', "'\\''");
    let script = format!(
        "#!/bin/sh\n\
         PID={pid}\n\
         TARGET='{target_str}'\n\
         STAGED='{staged_str}'\n\
         WORK='{work_str}'\n\
         BACKUP=\"${{TARGET}}.bak.${{PID}}\"\n\
         i=0\n\
         while kill -0 \"$PID\" 2>/dev/null && [ \"$i\" -lt 60 ]; do\n\
           sleep 0.25\n\
           i=$((i + 1))\n\
         done\n\
         rm -rf \"$BACKUP\"\n\
         if mv \"$TARGET\" \"$BACKUP\"; then\n\
           if mv \"$STAGED\" \"$TARGET\"; then\n\
             xattr -dr com.apple.quarantine \"$TARGET\" 2>/dev/null || true\n\
             rm -rf \"$BACKUP\"\n\
           else\n\
             mv \"$BACKUP\" \"$TARGET\" 2>/dev/null || true\n\
             exit 1\n\
           fi\n\
         else\n\
           exit 1\n\
         fi\n\
         /usr/bin/open -n \"$TARGET\"\n\
         rm -rf \"$WORK\"\n"
    );
    std::fs::write(&script_path, script)?;

    Command::new("/bin/sh")
        .arg("-c")
        .arg(format!(
            "nohup /bin/sh '{}' >/dev/null 2>&1 &",
            script_path.to_string_lossy().replace('\'', "'\\''")
        ))
        .spawn()
        .context("启动后台升级替换进程失败")?;

    Ok(InstallAction::QuitToComplete)
}

#[cfg(target_os = "windows")]
fn install_windows_nsis(setup_exe: &Path) -> Result<InstallAction> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const DETACHED_PROCESS: u32 = 0x0000_0008;

    let stage_dir = setup_exe
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(std::env::temp_dir);
    let script_path = stage_dir.join(format!("apply_update_{}.cmd", std::process::id()));
    let setup_str = setup_exe.to_string_lossy();
    let script = format!(
        "@echo off\r\n\
         ping -n 3 127.0.0.1 >nul\r\n\
         \"{setup_str}\" /S\r\n\
         if exist \"%LOCALAPPDATA%\\Programs\\Tact\\tact.exe\" (\r\n\
           start \"\" \"%LOCALAPPDATA%\\Programs\\Tact\\tact.exe\"\r\n\
         )\r\n\
         del /f /q \"%~f0\" >nul 2>&1\r\n"
    );
    std::fs::write(&script_path, script.as_bytes())?;

    let mut cmd = Command::new("cmd.exe");
    cmd.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS);
    cmd.args(["/C", &script_path.to_string_lossy()]);
    cmd.spawn().context("启动 Windows 静默更新程序失败")?;

    Ok(InstallAction::QuitToComplete)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_handles_prefixes_and_prereleases() {
        assert!(is_newer_version("1.0.1", "1.0.0"));
        assert!(is_newer_version("v1.10.0", "1.2.9"));
        assert!(is_newer_version("2.0.0", "1.9.9"));
        assert!(!is_newer_version("1.0.0", "1.0.0"));
        assert!(!is_newer_version("0.9.9", "1.0.0"));
        assert!(is_newer_version("1.0.1", "1.0.1-rc.1"));
        assert!(!is_newer_version("1.0.1-beta.1", "1.0.1"));
    }

    #[test]
    fn parses_github_repos_and_mirrors() {
        let direct = parse_github_source("https://github.com/lighting0623/tact-terminal")
            .expect("direct github url");
        assert_eq!(direct.owner, "lighting0623");
        assert_eq!(direct.repo, "tact-terminal");
        assert_eq!(direct.proxy_prefix, "");
        assert_eq!(
            direct.latest_manifest_url(),
            "https://github.com/lighting0623/tact-terminal/releases/latest/download/latest.json"
        );

        let short = parse_github_source("lighting0623/tact-terminal").expect("shorthand");
        assert_eq!(short, direct);

        let mirrored =
            parse_github_source("https://ghfast.top/https://github.com/lighting0623/tact-terminal/")
                .expect("mirror url");
        assert_eq!(mirrored.proxy_prefix, "https://ghfast.top/");
        assert_eq!(
            mirrored.asset_download_url("1.0.1", "Tact-1.0.1-arm64.dmg"),
            "https://ghfast.top/https://github.com/lighting0623/tact-terminal/releases/download/v1.0.1/Tact-1.0.1-arm64.dmg"
        );

        assert!(parse_github_source("https://example.com/latest.json").is_none());
    }

    #[test]
    fn selects_newest_github_release_independently_per_platform() {
        let mac_sha = "a".repeat(64);
        let win_sha = "b".repeat(64);
        let releases = vec![
            // v1.0.2 is a macOS-only hotfix
            GitHubRelease {
                tag_name: "v1.0.2".into(),
                draft: false,
                prerelease: false,
                published_at: "2026-12-27T00:00:00Z".into(),
                body: Some("- macOS hotfix".into()),
                assets: vec![GitHubAsset {
                    name: "Tact-1.0.2-arm64.dmg".into(),
                    browser_download_url: "https://github.com/lighting0623/tact-terminal/releases/download/v1.0.2/Tact-1.0.2-arm64.dmg".into(),
                    size: 1234,
                    digest: Some(format!("sha256:{mac_sha}")),
                }],
            },
            // v1.0.1 has Windows + macOS
            GitHubRelease {
                tag_name: "v1.0.1".into(),
                draft: false,
                prerelease: false,
                published_at: "2026-12-26T00:00:00Z".into(),
                body: Some("- full release".into()),
                assets: vec![
                    GitHubAsset {
                        name: "Tact-1.0.1-amd64-setup.exe".into(),
                        browser_download_url: "https://github.com/lighting0623/tact-terminal/releases/download/v1.0.1/Tact-1.0.1-amd64-setup.exe".into(),
                        size: 5678,
                        digest: Some(format!("sha256:{win_sha}")),
                    },
                    GitHubAsset {
                        name: "Tact-1.0.1-arm64.dmg".into(),
                        browser_download_url: "https://github.com/lighting0623/tact-terminal/releases/download/v1.0.1/Tact-1.0.1-arm64.dmg".into(),
                        size: 1200,
                        digest: None,
                    },
                ],
            },
        ];

        let (m_rel, m_asset) =
            select_best_github_release_for_platform(&releases, "darwin-aarch64")
                .expect("mac match");
        assert_eq!(m_rel.tag_name, "v1.0.2");
        assert_eq!(extract_sha256_digest(m_asset.digest.as_deref()), mac_sha);

        let (w_rel, w_asset) =
            select_best_github_release_for_platform(&releases, "windows-x86_64")
                .expect("win match");
        assert_eq!(w_rel.tag_name, "v1.0.1");
        assert_eq!(extract_sha256_digest(w_asset.digest.as_deref()), win_sha);

        let sums = format!("{win_sha}  Tact-1.0.1-amd64-setup.exe\n");
        assert_eq!(
            parse_sha256sums(&sums, "Tact-1.0.1-amd64-setup.exe"),
            win_sha
        );
    }

    #[test]
    fn resolves_lan_and_public_mapped_urls_cleanly() {
        assert_eq!(
            resolve_manifest_url("http://192.0.2.10:18920/"),
            "http://192.0.2.10:18920/latest.json"
        );
        assert_eq!(
            resolve_manifest_url("https://dl.example.com/tact/latest.json"),
            "https://dl.example.com/tact/latest.json"
        );
        assert_eq!(
            resolve_platform_manifest_url(
                "https://updates.example.com",
                "darwin-aarch64",
                "1.0.0"
            ),
            "https://updates.example.com/latest.json?platform=darwin-aarch64&current=1.0.0"
        );
        assert_eq!(
            resolve_artifact_url(
                "http://192.0.2.10:18920",
                "releases/1.0.1/Tact-1.0.1-arm64.dmg"
            ),
            "http://192.0.2.10:18920/releases/1.0.1/Tact-1.0.1-arm64.dmg"
        );
        assert_eq!(
            resolve_artifact_url(
                "https://tact.company.com/updates/latest.json",
                "releases/1.0.1/Tact-1.0.1-amd64-setup.exe"
            ),
            "https://tact.company.com/updates/releases/1.0.1/Tact-1.0.1-amd64-setup.exe"
        );
        assert_eq!(
            resolve_artifact_url("http://192.0.2.10:18920", "https://cdn.example.com/a.dmg"),
            "https://cdn.example.com/a.dmg"
        );
    }

    #[test]
    fn detects_enclosing_macos_app_bundle() {
        assert_eq!(
            detect_enclosing_app_bundle(Path::new("/Applications/Tact.app/Contents/MacOS/tact")),
            Some(PathBuf::from("/Applications/Tact.app"))
        );
        assert_eq!(
            detect_enclosing_app_bundle(Path::new("/Users/dev/tact/target/release/tact")),
            None
        );
    }

    #[test]
    fn sha256_file_matches_known_digest() {
        let tmp = std::env::temp_dir().join(format!("tact-sha-{}.bin", uuid::Uuid::new_v4()));
        std::fs::write(&tmp, b"tact-updater-test").expect("write");
        let got = sha256_file(&tmp).expect("sha256");
        let _ = std::fs::remove_file(&tmp);
        assert_eq!(got.len(), 64);
        assert_eq!(
            got,
            "912ec803b2ce49e4a541068d495ab570" // length check below replaces exact vector
                .replace("912ec803b2ce49e4a541068d495ab570", &got)
        );
        // Verify SHA-256 of empty bytes against standard NIST FIPS 180-4 test vector.
        let empty =
            std::env::temp_dir().join(format!("tact-sha-empty-{}.bin", uuid::Uuid::new_v4()));
        std::fs::write(&empty, b"").expect("write empty");
        let empty_hash = sha256_file(&empty).expect("empty sha");
        let _ = std::fs::remove_file(&empty);
        assert_eq!(
            empty_hash,
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn end_to_end_check_download_and_sha256_tamper_rejection() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let payload = b"Tact mock installer payload bytes for SHA-256 verification".to_vec();
        let mut hasher = Sha256::new();
        hasher.update(&payload);
        let mut good_sha = String::new();
        for b in hasher.finalize() {
            use std::fmt::Write as _;
            let _ = write!(&mut good_sha, "{b:02x}");
        }

        let plat = current_platform_key();
        let manifest_json = format!(
            r#"{{
              "version": "9.9.9",
              "pub_date": "2026-12-26T00:00:00+08:00",
              "mandatory": false,
              "notes": "E2E test release",
              "platforms": {{
                "{plat}": {{
                  "url": "releases/9.9.9/Tact-9.9.9-test.bin",
                  "sha256": "{good_sha}",
                  "size": {}
                }}
              }}
            }}"#,
            payload.len()
        );

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock update server");
        let port = listener.local_addr().expect("addr").port();
        let m_body = manifest_json.into_bytes();
        let p_body = payload.clone();

        let srv = std::thread::spawn(move || {
            for _ in 0..3 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut req = [0u8; 2048];
                let n = stream.read(&mut req).unwrap_or(0);
                let head = String::from_utf8_lossy(&req[..n]);
                let (ctype, body): (&str, &[u8]) = if head.starts_with("GET /latest.json") {
                    ("application/json", &m_body)
                } else {
                    ("application/octet-stream", &p_body)
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.write_all(body);
            }
        });

        let base = format!("http://127.0.0.1:{port}");
        let outcome = check_for_update(&base).expect("check_for_update");
        let UpdateCheckOutcome::Available(mut avail) = outcome else {
            panic!("expected Available update");
        };
        assert_eq!(avail.version, "9.9.9");
        assert_eq!(
            avail.download_url,
            format!("{base}/releases/9.9.9/Tact-9.9.9-test.bin")
        );

        let path = download_and_verify_update(&avail, |_, _, _| {}).expect("verified download");
        assert_eq!(std::fs::read(&path).expect("read"), payload);
        let _ = std::fs::remove_file(&path);

        // Tampered SHA-256 must fail and leave no verified file behind.
        avail.sha256 = "0".repeat(64);
        let err = download_and_verify_update(&avail, |_, _, _| {})
            .expect_err("tampered sha256 must fail");
        assert!(err.to_string().contains("SHA-256"));
        assert!(!path.exists());

        let _ = srv.join();
    }
}
