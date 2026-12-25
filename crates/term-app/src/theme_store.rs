use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::theme::{Theme, ThemeSpec, builtin_theme_specs, is_light_bg};

pub const ITERM2_REPO_URL: &str = "https://github.com/mbadolato/iterm2-color-schemes";
const ITERM2_CATALOG_API: &str =
    "https://api.github.com/repos/mbadolato/iterm2-color-schemes/contents/schemes";
const ITERM2_RAW_BASE: &str =
    "https://raw.githubusercontent.com/mbadolato/iterm2-color-schemes/master/schemes";
const ITERM2_CDN_BASE: &str =
    "https://cdn.jsdelivr.net/gh/mbadolato/iterm2-color-schemes@master/schemes";

/// Popular curated picks from `mbadolato/iterm2-color-schemes` shown immediately in the
/// online import modal before/even if the GitHub directory API is unavailable.
pub const POPULAR_ITERM2_SCHEMES: &[&str] = &[
    "Dracula",
    "Nord",
    "Ayu Mirage",
    "Ayu Light",
    "Night Owl",
    "Cobalt2",
    "Monokai Pro",
    "SynthWave84",
    "Vesper",
    "MaterialDark",
    "Snazzy",
    "Tomorrow Night",
    "Zenburn",
    "Iceberg Dark",
    "Palenight",
    "Horizon",
    "Shades of Purple",
    "BlulocoLight",
];

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct CustomThemesFile {
    version: u32,
    themes: Vec<ThemeSpec>,
}

/// Manages the 20 built-in flagship themes plus persistent user-imported custom themes
/// stored at `~/.config/my-terminal/themes.json`.
#[derive(Clone, Debug)]
pub struct ThemeStore {
    path: PathBuf,
    builtins: Vec<ThemeSpec>,
    custom: Vec<ThemeSpec>,
}

impl ThemeStore {
    pub fn default_path() -> PathBuf {
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("my-terminal")
            .join("themes.json")
    }

    pub fn load_default() -> Self {
        Self::load(Self::default_path())
    }

    pub fn load(path: PathBuf) -> Self {
        let builtins = builtin_theme_specs();
        let file = term_core::load_config(&path, "自定义主题", |raw| {
            serde_json::from_str::<CustomThemesFile>(raw).ok()
        });
        let custom = file
            .map(|mut f| {
                for t in &mut f.themes {
                    t.builtin = false;
                }
                f.themes
            })
            .unwrap_or_default();
        Self {
            path,
            builtins,
            custom,
        }
    }

    fn save(&self) -> Result<()> {
        let body = serde_json::to_string_pretty(&CustomThemesFile {
            version: 1,
            themes: self.custom.clone(),
        })?;
        term_core::save_config(&self.path, &body, false)?;
        Ok(())
    }

    pub fn all_themes(&self) -> Vec<ThemeSpec> {
        let mut all = self.builtins.clone();
        all.extend(self.custom.clone());
        all
    }

    pub fn custom_themes(&self) -> &[ThemeSpec] {
        &self.custom
    }

    pub fn find(&self, id: &str) -> Option<ThemeSpec> {
        self.builtins
            .iter()
            .chain(self.custom.iter())
            .find(|t| t.id == id)
            .cloned()
    }

    /// Resolve a theme ID (built-in or custom) into `(ThemeSpec, Theme)` with safe fallback.
    pub fn resolve_theme(&self, id: &str, fallback_light: bool) -> (ThemeSpec, Theme) {
        if let Some(spec) = self.find(id) {
            let theme = Theme::from_spec(&spec);
            return (spec, theme);
        }
        // Map legacy IDs gracefully
        let mapped = match id {
            "warp_light" => "github_light",
            "warp_dark" => "one_dark",
            "dracula" => "tokyo_night",
            "nord" => "everforest_dark",
            _ => {
                if fallback_light {
                    "solarized_light"
                } else {
                    "solarized_dark"
                }
            }
        };
        let spec = self
            .find(mapped)
            .unwrap_or_else(|| self.builtins[0].clone());
        let theme = Theme::from_spec(&spec);
        (spec, theme)
    }

    pub fn upsert_custom(&mut self, mut spec: ThemeSpec) -> Result<ThemeSpec> {
        spec.builtin = false;
        if spec.id.trim().is_empty() || self.builtins.iter().any(|b| b.id == spec.id) {
            spec.id = format!("custom:{}", slugify(&spec.name));
        }
        if let Some(existing) = self.custom.iter_mut().find(|t| t.id == spec.id) {
            *existing = spec.clone();
        } else {
            self.custom.push(spec.clone());
        }
        self.save()?;
        Ok(spec)
    }

    pub fn delete_custom(&mut self, id: &str) -> Result<bool> {
        if self.builtins.iter().any(|b| b.id == id) {
            bail!("内置默认主题不可删除");
        }
        let before = self.custom.len();
        self.custom.retain(|t| t.id != id);
        let removed = self.custom.len() != before;
        if removed {
            self.save()?;
        }
        Ok(removed)
    }

    /// Import one or more themes from a local file (`.itermcolors`, `.json`, `.yaml`/`.yml`, `.toml`).
    pub fn import_from_file(&mut self, path: &Path) -> Result<Vec<ThemeSpec>> {
        let raw = std::fs::read_to_string(path)
            .with_context(|| format!("读取主题文件失败：{}", path.display()))?;
        let name_hint = path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "Imported Theme".to_string());
        let source = path
            .file_name()
            .map(|s| format!("本地导入 · {}", s.to_string_lossy()))
            .unwrap_or_else(|| "本地导入".to_string());
        self.import_from_str(&name_hint, &raw, &source)
    }

    /// Auto-detect format and import theme(s) from string content.
    pub fn import_from_str(
        &mut self,
        name_hint: &str,
        raw: &str,
        source: &str,
    ) -> Result<Vec<ThemeSpec>> {
        let trimmed = raw.trim();
        let parsed = if trimmed.contains("<plist") || trimmed.contains("Ansi 0 Color") {
            vec![parse_itermcolors(name_hint, trimmed, source)?]
        } else if trimmed.starts_with('{') || trimmed.starts_with('[') {
            parse_json_themes(name_hint, trimmed, source)?
        } else if trimmed.contains("[colors.") || trimmed.contains("[colors]") {
            vec![parse_alacritty_toml(name_hint, trimmed, source)?]
        } else if trimmed.contains("terminal_colors:")
            || trimmed.contains("background:")
            || trimmed.contains("foreground:")
        {
            vec![parse_warp_yaml(name_hint, trimmed, source)?]
        } else {
            bail!(
                "无法识别的主题格式（支持 .itermcolors / Windows Terminal 或导出 .json / Warp .yaml / Alacritty .toml）"
            );
        };

        let mut saved = Vec::new();
        for spec in parsed {
            saved.push(self.upsert_custom(spec)?);
        }
        Ok(saved)
    }

    pub fn export_all_custom_json(&self) -> Result<String> {
        let bundle = CustomThemesFile {
            version: 1,
            themes: self.custom.clone(),
        };
        Ok(serde_json::to_string_pretty(&bundle)?)
    }
}

/// Export any [`ThemeSpec`] into a standard macOS iTerm2 `.itermcolors` XML plist file.
pub fn export_itermcolors(spec: &ThemeSpec) -> String {
    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n",
    );
    for (idx, &color) in spec.ansi_16.iter().enumerate() {
        push_plist_color(&mut out, &format!("Ansi {idx} Color"), color);
    }
    push_plist_color(&mut out, "Background Color", spec.bg);
    push_plist_color(&mut out, "Bold Color", spec.fg);
    push_plist_color(&mut out, "Cursor Color", spec.cursor);
    push_plist_color(&mut out, "Cursor Text Color", spec.bg);
    push_plist_color(&mut out, "Foreground Color", spec.fg);
    push_plist_color(&mut out, "Selected Text Color", spec.fg);
    push_plist_color(&mut out, "Selection Color", spec.selection);
    out.push_str("</dict>\n</plist>\n");
    out
}

fn push_plist_color(out: &mut String, key: &str, color: u32) {
    let r = (((color >> 16) & 0xff) as f64) / 255.0;
    let g = (((color >> 8) & 0xff) as f64) / 255.0;
    let b = ((color & 0xff) as f64) / 255.0;
    out.push_str(&format!(
        "\t<key>{key}</key>\n\
         \t<dict>\n\
         \t\t<key>Alpha Component</key>\n\
         \t\t<real>1</real>\n\
         \t\t<key>Blue Component</key>\n\
         \t\t<real>{b:.16}</real>\n\
         \t\t<key>Color Space</key>\n\
         \t\t<string>sRGB</string>\n\
         \t\t<key>Green Component</key>\n\
         \t\t<real>{g:.16}</real>\n\
         \t\t<key>Red Component</key>\n\
         \t\t<real>{r:.16}</real>\n\
         \t</dict>\n"
    ));
}

/// Parse an iTerm2 `.itermcolors` XML plist (standard format of `mbadolato/iterm2-color-schemes`).
pub fn parse_itermcolors(name_hint: &str, xml: &str, source: &str) -> Result<ThemeSpec> {
    let mut colors: HashMap<String, u32> = HashMap::new();
    let mut pos = 0;

    while let Some(key_start) = xml[pos..].find("<key>") {
        let ks = pos + key_start + 5;
        let Some(key_end_rel) = xml[ks..].find("</key>") else {
            break;
        };
        let key_name = xml[ks..ks + key_end_rel].trim().to_string();
        let after_key = ks + key_end_rel + 6;

        // Check if the immediately following XML tag is `<dict>`
        let rest = xml[after_key..].trim_start();
        if let Some(after_dict) = rest.strip_prefix("<dict>")
            && let Some(dict_close) = after_dict.find("</dict>")
        {
            let dict_body = &after_dict[..dict_close];
            if let Some(rgb_val) = parse_iterm_color_dict(dict_body) {
                colors.insert(key_name, rgb_val);
            }
            let consumed = (xml[after_key..].len() - rest.len()) + 6 + dict_close + 7;
            pos = after_key + consumed;
            continue;
        }
        pos = after_key;
    }

    let bg = *colors
        .get("Background Color")
        .ok_or_else(|| anyhow!("iTerm2 主题缺少 Background Color"))?;
    let fg = *colors
        .get("Foreground Color")
        .ok_or_else(|| anyhow!("iTerm2 主题缺少 Foreground Color"))?;
    let is_light = is_light_bg(bg);
    let default_ansi = default_ansi_fallback(is_light);
    let mut ansi_16 = default_ansi;
    for (idx, slot) in ansi_16.iter_mut().enumerate() {
        if let Some(&c) = colors.get(&format!("Ansi {idx} Color")) {
            *slot = c;
        }
    }
    let cursor = colors.get("Cursor Color").copied().unwrap_or(fg);
    let selection = colors
        .get("Selection Color")
        .copied()
        .unwrap_or_else(|| crate::theme::mix_rgb(bg, ansi_16[4], 0.25));
    let accent = pick_theme_accent(bg, cursor, &ansi_16);
    let clean_name = name_hint
        .trim()
        .trim_end_matches(".itermcolors")
        .to_string();

    Ok(ThemeSpec {
        id: format!("custom:{}", slugify(&clean_name)),
        name: clean_name,
        family: "导入主题".into(),
        is_light,
        builtin: false,
        source: source.to_string(),
        bg,
        fg,
        cursor,
        selection,
        accent,
        ansi_16,
        surfaces: None,
    })
}

fn parse_iterm_color_dict(dict_body: &str) -> Option<u32> {
    let mut r: Option<f64> = None;
    let mut g: Option<f64> = None;
    let mut b: Option<f64> = None;
    let mut pos = 0;

    while let Some(ks_rel) = dict_body[pos..].find("<key>") {
        let ks = pos + ks_rel + 5;
        let ke = ks + dict_body[ks..].find("</key>")?;
        let key = dict_body[ks..ke].trim();
        let after_key = ke + 6;
        let rest = dict_body[after_key..].trim_start();
        let value = extract_plist_number(rest);
        match key {
            "Red Component" => r = value,
            "Green Component" => g = value,
            "Blue Component" => b = value,
            _ => {}
        }
        pos = after_key;
    }

    let r = (r?.clamp(0.0, 1.0) * 255.0).round() as u32;
    let g = (g?.clamp(0.0, 1.0) * 255.0).round() as u32;
    let b = (b?.clamp(0.0, 1.0) * 255.0).round() as u32;
    Some((r << 16) | (g << 8) | b)
}

fn extract_plist_number(rest: &str) -> Option<f64> {
    for (open, close) in [
        ("<real>", "</real>"),
        ("<integer>", "</integer>"),
        ("<string>", "</string>"),
    ] {
        if let Some(after) = rest.strip_prefix(open)
            && let Some(end) = after.find(close)
        {
            return after[..end].trim().parse::<f64>().ok();
        }
    }
    None
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WindowsTerminalScheme {
    name: Option<String>,
    background: String,
    foreground: String,
    cursor_color: Option<String>,
    selection_background: Option<String>,
    black: Option<String>,
    red: Option<String>,
    green: Option<String>,
    yellow: Option<String>,
    blue: Option<String>,
    purple: Option<String>,
    cyan: Option<String>,
    white: Option<String>,
    bright_black: Option<String>,
    bright_red: Option<String>,
    bright_green: Option<String>,
    bright_yellow: Option<String>,
    bright_blue: Option<String>,
    bright_purple: Option<String>,
    bright_cyan: Option<String>,
    bright_white: Option<String>,
}

fn parse_json_themes(name_hint: &str, raw: &str, source: &str) -> Result<Vec<ThemeSpec>> {
    // 1. CustomThemesFile bundle `{ "version": 1, "themes": [...] }`
    if let Ok(bundle) = serde_json::from_str::<CustomThemesFile>(raw)
        && !bundle.themes.is_empty()
    {
        return Ok(bundle
            .themes
            .into_iter()
            .map(|mut t| {
                t.builtin = false;
                if t.source.is_empty() {
                    t.source = source.to_string();
                }
                t
            })
            .collect());
    }
    // 2. Single exported ThemeSpec
    if let Ok(mut single) = serde_json::from_str::<ThemeSpec>(raw) {
        single.builtin = false;
        if single.source.is_empty() {
            single.source = source.to_string();
        }
        return Ok(vec![single]);
    }
    // 3. Array of ThemeSpec
    if let Ok(list) = serde_json::from_str::<Vec<ThemeSpec>>(raw)
        && !list.is_empty()
    {
        return Ok(list);
    }
    // 4. Windows Terminal JSON scheme (single or array)
    if let Ok(wt) = serde_json::from_str::<WindowsTerminalScheme>(raw) {
        return Ok(vec![wt_to_spec(wt, name_hint, source)?]);
    }
    if let Ok(wt_list) = serde_json::from_str::<Vec<WindowsTerminalScheme>>(raw)
        && !wt_list.is_empty()
    {
        let mut out = Vec::new();
        for (idx, wt) in wt_list.into_iter().enumerate() {
            let hint = format!("{name_hint} {}", idx + 1);
            out.push(wt_to_spec(wt, &hint, source)?);
        }
        return Ok(out);
    }
    bail!("JSON 主题格式无法解析（支持 Tact 导出 JSON 或 Windows Terminal 配色 JSON）")
}

fn wt_to_spec(wt: WindowsTerminalScheme, name_hint: &str, source: &str) -> Result<ThemeSpec> {
    let bg = parse_hex_color(&wt.background)?;
    let fg = parse_hex_color(&wt.foreground)?;
    let is_light = is_light_bg(bg);
    let fb = default_ansi_fallback(is_light);
    let slots = [
        wt.black,
        wt.red,
        wt.green,
        wt.yellow,
        wt.blue,
        wt.purple,
        wt.cyan,
        wt.white,
        wt.bright_black,
        wt.bright_red,
        wt.bright_green,
        wt.bright_yellow,
        wt.bright_blue,
        wt.bright_purple,
        wt.bright_cyan,
        wt.bright_white,
    ];
    let mut ansi_16 = fb;
    for (i, slot) in slots.into_iter().enumerate() {
        if let Some(hex) = slot
            && let Ok(c) = parse_hex_color(&hex)
        {
            ansi_16[i] = c;
        }
    }
    let cursor = wt
        .cursor_color
        .as_deref()
        .and_then(|s| parse_hex_color(s).ok())
        .unwrap_or(fg);
    let selection = wt
        .selection_background
        .as_deref()
        .and_then(|s| parse_hex_color(s).ok())
        .unwrap_or_else(|| crate::theme::mix_rgb(bg, ansi_16[4], 0.25));
    let name = wt
        .name
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| name_hint.to_string());
    let accent = pick_theme_accent(bg, cursor, &ansi_16);
    Ok(ThemeSpec {
        id: format!("custom:{}", slugify(&name)),
        name,
        family: "导入主题".into(),
        is_light,
        builtin: false,
        source: source.to_string(),
        bg,
        fg,
        cursor,
        selection,
        accent,
        ansi_16,
        surfaces: None,
    })
}

/// Parse Warp YAML theme format (from `mbadolato/iterm2-color-schemes/warp/*.yaml`).
pub fn parse_warp_yaml(name_hint: &str, raw: &str, source: &str) -> Result<ThemeSpec> {
    let mut bg = None;
    let mut fg = None;
    let mut accent = None;
    let mut name = None;
    let mut normal: HashMap<String, u32> = HashMap::new();
    let mut bright: HashMap<String, u32> = HashMap::new();
    let mut section = "";

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        if indent == 0 {
            section = "";
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let key = k.trim();
            let val = v.trim().trim_matches('\'').trim_matches('"');
            if val.is_empty() {
                if key == "normal" {
                    section = "normal";
                } else if key == "bright" {
                    section = "bright";
                }
                continue;
            }
            match (section, key) {
                ("", "name") => name = Some(val.to_string()),
                ("", "background") => bg = parse_hex_color(val).ok(),
                ("", "foreground") => fg = parse_hex_color(val).ok(),
                ("", "accent") => accent = parse_hex_color(val).ok(),
                ("normal", k) => {
                    if let Ok(c) = parse_hex_color(val) {
                        normal.insert(k.to_string(), c);
                    }
                }
                ("bright", k) => {
                    if let Ok(c) = parse_hex_color(val) {
                        bright.insert(k.to_string(), c);
                    }
                }
                _ => {}
            }
        }
    }

    let bg = bg.ok_or_else(|| anyhow!("YAML 主题缺少 background 字段"))?;
    let fg = fg.ok_or_else(|| anyhow!("YAML 主题缺少 foreground 字段"))?;
    let is_light = is_light_bg(bg);
    let mut ansi_16 = default_ansi_fallback(is_light);
    let keys = [
        "black", "red", "green", "yellow", "blue", "magenta", "cyan", "white",
    ];
    for (i, k) in keys.iter().enumerate() {
        if let Some(&c) = normal.get(*k) {
            ansi_16[i] = c;
        }
        if let Some(&c) = bright.get(*k) {
            ansi_16[i + 8] = c;
        }
    }
    let accent_c = accent.unwrap_or_else(|| pick_theme_accent(bg, fg, &ansi_16));
    let theme_name = name.unwrap_or_else(|| name_hint.to_string());
    Ok(ThemeSpec {
        id: format!("custom:{}", slugify(&theme_name)),
        name: theme_name,
        family: "导入主题".into(),
        is_light,
        builtin: false,
        source: source.to_string(),
        bg,
        fg,
        cursor: accent_c,
        selection: crate::theme::mix_rgb(bg, accent_c, 0.24),
        accent: accent_c,
        ansi_16,
        surfaces: None,
    })
}

/// Parse Alacritty TOML theme format (from `mbadolato/iterm2-color-schemes/alacritty/*.toml`).
pub fn parse_alacritty_toml(name_hint: &str, raw: &str, source: &str) -> Result<ThemeSpec> {
    let val: toml::Value = toml::from_str(raw).context("解析 Alacritty TOML 主题失败")?;
    let colors = val
        .get("colors")
        .ok_or_else(|| anyhow!("TOML 主题缺少 [colors] 段"))?;
    let primary = colors
        .get("primary")
        .ok_or_else(|| anyhow!("TOML 主题缺少 [colors.primary] 段"))?;
    let bg_str = primary
        .get("background")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow!("缺少 colors.primary.background"))?;
    let fg_str = primary
        .get("foreground")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow!("缺少 colors.primary.foreground"))?;
    let bg = parse_hex_color(bg_str)?;
    let fg = parse_hex_color(fg_str)?;
    let is_light = is_light_bg(bg);
    let mut ansi_16 = default_ansi_fallback(is_light);
    let keys = [
        "black", "red", "green", "yellow", "blue", "magenta", "cyan", "white",
    ];
    for (i, k) in keys.iter().enumerate() {
        if let Some(s) = colors
            .get("normal")
            .and_then(|t| t.get(*k))
            .and_then(|v| v.as_str())
            && let Ok(c) = parse_hex_color(s)
        {
            ansi_16[i] = c;
        }
        if let Some(s) = colors
            .get("bright")
            .and_then(|t| t.get(*k))
            .and_then(|v| v.as_str())
            && let Ok(c) = parse_hex_color(s)
        {
            ansi_16[i + 8] = c;
        }
    }
    let cursor = colors
        .get("cursor")
        .and_then(|t| t.get("cursor"))
        .and_then(|v| v.as_str())
        .and_then(|s| parse_hex_color(s).ok())
        .unwrap_or(fg);
    let selection = colors
        .get("selection")
        .and_then(|t| t.get("background"))
        .and_then(|v| v.as_str())
        .and_then(|s| parse_hex_color(s).ok())
        .unwrap_or_else(|| crate::theme::mix_rgb(bg, ansi_16[4], 0.25));
    let accent = pick_theme_accent(bg, cursor, &ansi_16);
    Ok(ThemeSpec {
        id: format!("custom:{}", slugify(name_hint)),
        name: name_hint.to_string(),
        family: "导入主题".into(),
        is_light,
        builtin: false,
        source: source.to_string(),
        bg,
        fg,
        cursor,
        selection,
        accent,
        ansi_16,
        surfaces: None,
    })
}

fn curl_command() -> Command {
    #[cfg(windows)]
    {
        let mut cmd = Command::new("curl.exe");
        cmd.creation_flags(0x0800_0000);
        cmd
    }
    #[cfg(not(windows))]
    {
        Command::new("/usr/bin/curl")
    }
}

/// Fetch the live list of 300+ theme names from `mbadolato/iterm2-color-schemes` on GitHub.
pub async fn fetch_iterm2_catalog() -> Result<Vec<String>> {
    let out = curl_command()
        .args([
            "-fsSL",
            "--max-time",
            "15",
            "-H",
            "Accept: application/vnd.github+json",
            "-H",
            "User-Agent: Tact",
            ITERM2_CATALOG_API,
        ])
        .output()
        .await
        .context("调用 curl 拉取 iTerm2 主题列表失败")?;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        bail!("连接 GitHub 获取主题列表失败：{}", stderr.trim());
    }

    #[derive(Deserialize)]
    struct GhEntry {
        name: String,
    }
    let entries: Vec<GhEntry> =
        serde_json::from_slice(&out.stdout).context("解析 GitHub 主题目录 JSON 失败")?;
    let mut names: Vec<String> = entries
        .into_iter()
        .filter_map(|e| e.name.strip_suffix(".itermcolors").map(str::to_string))
        .collect();
    names.sort_by_key(|a| a.to_lowercase());
    Ok(names)
}

/// Download a `.itermcolors` (or raw JSON/YAML/TOML) theme by scheme name from
/// `mbadolato/iterm2-color-schemes` or from a pasted GitHub / raw URL.
pub async fn fetch_iterm2_scheme(name_or_url: &str) -> Result<(String, String)> {
    let trimmed = name_or_url.trim();
    if trimmed.is_empty() {
        bail!("请输入主题名称或 GitHub 链接");
    }

    let (display_name, urls): (String, Vec<String>) =
        if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
            let raw_url = normalize_github_url(trimmed);
            let stem = raw_url
                .rsplit('/')
                .next()
                .unwrap_or("Imported Theme")
                .split('?')
                .next()
                .unwrap_or("Imported Theme");
            let decoded = percent_decode(stem)
                .trim_end_matches(".itermcolors")
                .trim_end_matches(".json")
                .trim_end_matches(".yaml")
                .trim_end_matches(".yml")
                .trim_end_matches(".toml")
                .to_string();
            (decoded, vec![raw_url])
        } else {
            let clean = trimmed.trim_end_matches(".itermcolors");
            let encoded = percent_encode_path_segment(&format!("{clean}.itermcolors"));
            (
                clean.to_string(),
                vec![
                    format!("{ITERM2_RAW_BASE}/{encoded}"),
                    format!("{ITERM2_CDN_BASE}/{encoded}"),
                ],
            )
        };

    let mut last_err = String::new();
    for url in urls {
        let out = curl_command()
            .args(["-fsSL", "--max-time", "12", "-H", "User-Agent: Tact", &url])
            .output()
            .await;
        match out {
            Ok(o) if o.status.success() => {
                let body =
                    String::from_utf8(o.stdout).context("主题文件内容不是有效的 UTF-8 文本")?;
                return Ok((display_name, body));
            }
            Ok(o) => {
                last_err = String::from_utf8_lossy(&o.stderr).trim().to_string();
            }
            Err(e) => {
                last_err = e.to_string();
            }
        }
    }
    bail!("下载主题「{display_name}」失败（请确认名称与仓库一致或检查网络）：{last_err}")
}

fn normalize_github_url(url: &str) -> String {
    if let Some(rest) = url.strip_prefix("https://github.com/")
        && let Some((repo, path)) = rest.split_once("/blob/")
    {
        return format!("https://raw.githubusercontent.com/{repo}/{path}");
    }
    url.to_string()
}

fn percent_encode_path_segment(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 8);
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(val) = u8::from_str_radix(hex, 16)
        {
            out.push(val);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn parse_hex_color(raw: &str) -> Result<u32> {
    let s = raw
        .trim()
        .trim_start_matches('#')
        .trim_start_matches("0x")
        .trim_start_matches("0X");
    if s.len() == 6 {
        return u32::from_str_radix(s, 16).with_context(|| format!("无效十六进制颜色：{raw}"));
    }
    if s.len() == 8 {
        return u32::from_str_radix(&s[..6], 16)
            .with_context(|| format!("无效十六进制颜色：{raw}"));
    }
    bail!("无效十六进制颜色：{raw}")
}

fn pick_theme_accent(bg: u32, cursor: u32, ansi: &[u32; 16]) -> u32 {
    // Prefer vivid ANSI blue (4), cyan (6), or bright blue (12) with solid WCAG contrast against bg
    for &cand in &[ansi[4], ansi[12], ansi[6], cursor, ansi[5], ansi[2]] {
        if crate::theme::contrast_ratio(cand, bg) >= 3.4 {
            return cand;
        }
    }
    ansi[4]
}

fn default_ansi_fallback(is_light: bool) -> [u32; 16] {
    if is_light {
        [
            0x24292f, 0xcf222e, 0x1a7f37, 0x9a6700, 0x0969da, 0x8250df, 0x1b7c83, 0x6e7781,
            0x57606a, 0xa40e26, 0x2da44e, 0xbf8700, 0x218bff, 0xa475f9, 0x3192aa, 0x24292f,
        ]
    } else {
        [
            0x3c3f4a, 0xf38ba8, 0xa6e3a1, 0xf9e2af, 0x89b4fa, 0xcba6f7, 0x94e2d5, 0xcdd6f4,
            0x585b70, 0xf38ba8, 0xa6e3a1, 0xf9e2af, 0x89b4fa, 0xcba6f7, 0x94e2d5, 0xffffff,
        ]
    }
}

fn slugify(name: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if ch > '\x7f' && !ch.is_whitespace() {
            out.push(ch);
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('_');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches('_').to_string();
    if trimmed.is_empty() {
        "imported".to_string()
    } else {
        trimmed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{best_fg_on, contrast_ratio, solid_fill_pair};

    #[test]
    fn the_built_in_themes_come_in_pairs_and_are_readable() {
        let store = ThemeStore::load(
            std::env::temp_dir().join(format!("mt_themes_test_{}.json", uuid::Uuid::new_v4())),
        );
        let themes = store.all_themes();
        assert_eq!(themes.len(), 20);
        for theme in &themes {
            let pair: Vec<_> = themes.iter().filter(|t| t.family == theme.family).collect();
            assert_eq!(pair.len(), 2, "{}", theme.family);
            assert_ne!(pair[0].is_light, pair[1].is_light, "{}", theme.family);

            let fg = best_fg_on(theme.accent);
            assert!(contrast_ratio(fg, theme.accent) >= 4.5, "{}", theme.name);
            // Solid buttons, the harmless and the destructive, are readable with their own text.
            for solid in [theme.accent, theme.ansi_16[1]] {
                let (fill, text) = solid_fill_pair(solid);
                let contrast = contrast_ratio(text, fill);
                assert!(contrast >= 4.5, "{} {fill:06x}: {contrast}", theme.name);
            }
            let _ = Theme::from_spec(theme);
        }
    }

    #[test]
    fn itermcolors_export_and_parse_roundtrips_cleanly() {
        let orig = builtin_theme_specs()
            .into_iter()
            .find(|t| t.id == "catppuccin_mocha")
            .expect("mocha");
        let plist = export_itermcolors(&orig);
        let parsed = parse_itermcolors("Catppuccin Mocha", &plist, "iTerm2").expect("parse");
        assert_eq!(parsed.bg, orig.bg);
        assert_eq!(parsed.fg, orig.fg);
        assert_eq!(parsed.ansi_16, orig.ansi_16);
        assert!(!parsed.is_light);
    }

    #[test]
    fn parses_windows_terminal_json_warp_yaml_and_alacritty_toml() {
        let wt_json = r##"{
            "name": "Ayu Mirage Test",
            "background": "#1f2430",
            "foreground": "#cbccc6",
            "blue": "#73d0ff",
            "red": "#ff3333"
        }"##;
        let wt = parse_json_themes("fallback", wt_json, "WT").expect("wt json");
        assert_eq!(wt.len(), 1);
        assert_eq!(wt[0].name, "Ayu Mirage Test");
        assert_eq!(wt[0].bg, 0x1f2430);
        assert!(!wt[0].is_light);

        let warp_yaml = r##"
accent: '#1e66f5'
background: '#eff1f5'
foreground: '#4c4f69'
terminal_colors:
  normal:
    red: '#d20f39'
    blue: '#1e66f5'
"##;
        let wy = parse_warp_yaml("Latte Import", warp_yaml, "Warp").expect("warp yaml");
        assert_eq!(wy.bg, 0xeff1f5);
        assert!(wy.is_light);
        assert_eq!(wy.ansi_16[1], 0xd20f39);

        let alacritty = r##"
[colors.primary]
background = "#282a36"
foreground = "#f8f8f2"
[colors.normal]
red = "#ff5555"
green = "#50fa7b"
"##;
        let al = parse_alacritty_toml("Dracula Toml", alacritty, "Alacritty").expect("toml");
        assert_eq!(al.bg, 0x282a36);
        assert_eq!(al.ansi_16[2], 0x50fa7b);
    }

    #[test]
    fn custom_theme_crud_persists_and_protects_builtins() {
        let dir = std::env::temp_dir().join(format!("mt_theme_crud_{}", uuid::Uuid::new_v4()));
        let tmp = dir.join("themes.json");
        let mut store = ThemeStore::load(tmp.clone());
        let sample = builtin_theme_specs()[0].clone();
        let plist = export_itermcolors(&sample);
        let imported = store
            .import_from_str("My Custom Solar", &plist, "测试")
            .expect("import");
        assert_eq!(imported.len(), 1);
        let custom_id = imported[0].id.clone();
        assert!(custom_id.starts_with("custom:"));

        // Reload from disk and confirm persistence
        let mut reloaded = ThemeStore::load(tmp.clone());
        assert!(reloaded.find(&custom_id).is_some());
        assert!(reloaded.delete_custom("solarized_dark").is_err());
        assert!(reloaded.delete_custom(&custom_id).expect("delete custom"));
        assert!(reloaded.find(&custom_id).is_none());

        let _ = std::fs::remove_dir_all(dir);
    }
}
