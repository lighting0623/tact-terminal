use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use term_mcp::McpConfig;

use crate::shortcuts::ShortcutMap;
use crate::side_panels::{
    HOSTS_PANEL_MAX_W, HOSTS_PANEL_MIN_W, HOSTS_PANEL_W, SSH_NAV_MAX_W, SSH_NAV_MIN_W, SSH_NAV_W,
    WINDOWS_PANEL_MAX_W, WINDOWS_PANEL_MIN_W, WINDOWS_PANEL_W,
};
use crate::wallpaper::BackgroundSettings;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreference {
    /// Follow macOS system Light / Dark appearance automatically.
    #[default]
    System,
    /// Always use the configured Light theme.
    Light,
    /// Always use the configured Dark theme.
    Dark,
}

impl ThemePreference {
    pub const ALL: [ThemePreference; 3] = [
        ThemePreference::System,
        ThemePreference::Light,
        ThemePreference::Dark,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ThemePreference::System => "跟随系统",
            ThemePreference::Light => "始终浅色",
            ThemePreference::Dark => "始终深色",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CursorStyleSetting {
    #[default]
    Bar,
    Block,
    Underline,
}

impl CursorStyleSetting {
    pub const ALL: [CursorStyleSetting; 3] = [
        CursorStyleSetting::Bar,
        CursorStyleSetting::Block,
        CursorStyleSetting::Underline,
    ];

    pub fn label(self) -> &'static str {
        match self {
            CursorStyleSetting::Bar => "竖线",
            CursorStyleSetting::Block => "方块",
            CursorStyleSetting::Underline => "下划线",
        }
    }
}

/// A monospace font entry shown in Settings → 外观与主题 → 等宽字体.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontOption {
    /// Display name in the UI (e.g. `Maple Mono NF CN`, `Cascadia Code / CaskaydiaCove NF`).
    pub label: String,
    /// CoreText family name passed to GPUI when selected.
    pub family: String,
    /// Short Chinese description of font style.
    /// Whether this font (or one of its aliases) was detected on the local macOS system.
    pub installed: bool,
    /// Optional Homebrew cask name for one-click install command copy when not yet installed.
    pub brew_cask: Option<&'static str>,
}

/// Where the open windows are listed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowListPlace {
    /// At the left edge, with how each of them is doing, and the hosts below them.
    #[default]
    Side,
    /// As tabs in the title bar.
    Top,
}

impl WindowListPlace {
    pub const ALL: [Self; 2] = [Self::Side, Self::Top];

    pub fn label(self) -> &'static str {
        match self {
            Self::Side => "排在左边",
            Self::Top => "顶部标签栏",
        }
    }
}

/// The parts of the page that a new window shows until something is run in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartPart {
    Hosts,
    Undone,
    Commands,
    Folders,
}

impl StartPart {
    pub const ALL: [Self; 4] = [Self::Hosts, Self::Undone, Self::Commands, Self::Folders];

    pub fn label(self) -> &'static str {
        match self {
            Self::Hosts => "最近连接",
            Self::Undone => "没做完的",
            Self::Commands => "常用命令",
            Self::Folders => "最近目录",
        }
    }

    /// What there is to be seen in it.
    pub fn about(self) -> &'static str {
        match self {
            Self::Hosts => "主机和上次停在哪里",
            Self::Undone => "失败的命令和上传",
            Self::Commands => "近三个月用得最多的",
            Self::Folders => "待过的目录和 Git 改动",
        }
    }
}

/// Where the small picture of the monitor stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MonitorPlace {
    #[default]
    Sidebar,
    TopRight,
    BottomRight,
    /// A strip above the terminal, as wide as that.
    Top,
    TabBar,
}

impl MonitorPlace {
    pub const ALL: [Self; 5] = [
        Self::Sidebar,
        Self::TopRight,
        Self::BottomRight,
        Self::Top,
        Self::TabBar,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Sidebar => "侧边栏底部",
            Self::TopRight => "终端右上角",
            Self::BottomRight => "终端右下角",
            Self::Top => "终端顶部一条",
            Self::TabBar => "顶栏里",
        }
    }
}

/// What the small picture of the monitor shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MonitorFigure {
    Cpu,
    Memory,
    Disk,
    Network,
    Load,
}

impl MonitorFigure {
    pub const ALL: [Self; 5] = [
        Self::Cpu,
        Self::Memory,
        Self::Disk,
        Self::Network,
        Self::Load,
    ];
    const USUAL: [Self; 4] = [Self::Cpu, Self::Memory, Self::Disk, Self::Network];

    pub fn label(self) -> &'static str {
        match self {
            Self::Cpu => "CPU",
            Self::Memory => "内存",
            Self::Disk => "磁盘",
            Self::Network => "网络",
            Self::Load => "负载",
        }
    }
}

/// The parts of the monitor panel. They come in this order unless the user changes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MonitorSection {
    Cpu,
    Memory,
    Network,
    Disk,
    Processes,
    Gpu,
}

impl MonitorSection {
    pub const ALL: [Self; 6] = [
        Self::Cpu,
        Self::Memory,
        Self::Network,
        Self::Disk,
        Self::Processes,
        Self::Gpu,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Cpu => "CPU 与负载",
            Self::Memory => "内存",
            Self::Network => "网络",
            Self::Disk => "磁盘",
            Self::Processes => "进程",
            Self::Gpu => "GPU",
        }
    }

    /// `order` with every part in it exactly once. What it leaves out comes last.
    fn complete(order: &[Self]) -> Vec<Self> {
        let mut complete = Vec::with_capacity(Self::ALL.len());
        for section in order.iter().chain(&Self::ALL) {
            if !complete.contains(section) {
                complete.push(*section);
            }
        }
        complete
    }
}

/// Skips names that only a newer version knows, instead of giving up on all settings.
fn known_names<'de, D, T>(source: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let names = Vec::<serde_json::Value>::deserialize(source)?;
    Ok(names
        .into_iter()
        .filter_map(|name| serde_json::from_value(name).ok())
        .collect())
}

/// The same for a single one.
fn known_or_default<'de, D, T>(source: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned + Default,
{
    let name = serde_json::Value::deserialize(source)?;
    Ok(serde_json::from_value(name).unwrap_or_default())
}

/// Those of `all` that are among the `chosen` ones, each once.
fn in_order<T: Copy + PartialEq>(all: &[T], chosen: &[T]) -> Vec<T> {
    let is_chosen = |item: &T| chosen.contains(item);
    all.iter().copied().filter(is_chosen).collect()
}

/// Takes an item out of a list, or puts it in.
pub(crate) fn toggle<T: PartialEq>(list: &mut Vec<T>, item: T) {
    match list.iter().position(|other| *other == item) {
        Some(at) => drop(list.remove(at)),
        None => list.push(item),
    }
}

/// Persistent user preferences stored at `~/.config/my-terminal/settings.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub theme_mode: ThemePreference,
    /// Selected Light theme ID (built-in ID such as `solarized_light` or custom imported ID).
    pub light_theme: String,
    /// Selected Dark theme ID (built-in ID such as `solarized_dark` or custom imported ID).
    pub dark_theme: String,
    pub font_family: String,
    pub font_size: f32,
    pub line_height_ratio: f32,
    /// Disable macOS CoreGraphics font-smoothing stroke dilation so Retina/4K glyphs render razor-sharp.
    pub crisp_font_rendering: bool,
    pub cursor_style: CursorStyleSetting,
    pub default_classic_mode: bool,
    pub vim_mode: bool,
    pub inline_suggestions: bool,
    pub command_validation: bool,
    pub show_block_duration: bool,
    pub ssh_auto_warpify: bool,
    pub sftp_follow_cwd: bool,
    /// Open the file panel along with every new SSH connection.
    pub sftp_open_on_connect: bool,
    #[serde(deserialize_with = "known_or_default")]
    pub window_list: WindowListPlace,
    /// The list at the left edge is folded away, and tabs stand in for it.
    pub window_list_folded: bool,
    /// How wide it has been dragged.
    pub windows_panel_w: f32,
    /// How wide the list of hosts has been dragged.
    pub hosts_panel_w: f32,
    /// How wide the left navigation tree on the dedicated Host Manager page has been dragged.
    pub ssh_nav_w: f32,
    /// What a new window shows until something is run in it, which can be nothing at all.
    #[serde(deserialize_with = "known_names")]
    pub start_parts: Vec<StartPart>,
    /// Show how the connected host is doing, first of all as a small picture.
    pub show_ssh_telemetry: bool,
    #[serde(deserialize_with = "known_or_default")]
    pub monitor_place: MonitorPlace,
    #[serde(deserialize_with = "known_names")]
    pub monitor_figures: Vec<MonitorFigure>,
    /// All of it stands at the right edge of the window instead.
    pub monitor_docked: bool,
    #[serde(deserialize_with = "known_names")]
    pub monitor_order: Vec<MonitorSection>,
    pub prod_safety_guard: bool,
    /// Send a native macOS desktop notification when a background command takes >= N seconds (0 = off).
    pub notify_long_command_secs: u64,
    /// Automatically reconnect direct/agent SSH panes after network drop or lid wake.
    pub ssh_auto_reconnect: bool,
    /// Automatically archive sanitized production terminal commands & output excerpts locally.
    pub audit_prod_sessions: bool,
    pub audit_retention_days: u32,
    /// Optional custom SSH Agent Unix socket path (empty = use system `SSH_AUTH_SOCK`).
    pub ssh_agent_socket: String,
    /// Enable SSH Agent Forwarding (`ForwardAgent` / `-A`) by default for SSH connections.
    pub ssh_forward_agent_default: bool,
    /// Whether the user has completed or skipped the first-run welcome guide.
    pub onboarding_completed: bool,
    /// Optional explicit default local shell executable path (empty = auto-detect best shell).
    pub default_shell: String,
    /// Custom window background & wallpaper preferences (Solid / Image / Gradient, blur, opacity).
    pub background: BackgroundSettings,
    /// Automatically check for Tact updates silently shortly after startup.
    pub update_auto_check: bool,
    /// Optional version string the user chose to skip from automatic startup notifications.
    pub skipped_update_version: Option<String>,
    pub mcp: McpConfig,
    pub shortcuts: ShortcutMap,
}

pub fn default_mono_font_family() -> String {
    #[cfg(target_os = "windows")]
    {
        "Cascadia Mono".to_string()
    }
    #[cfg(not(target_os = "windows"))]
    {
        "Menlo".to_string()
    }
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            theme_mode: ThemePreference::System,
            light_theme: "solarized_light".to_string(),
            dark_theme: "solarized_dark".to_string(),
            font_family: default_mono_font_family(),
            font_size: 14.0,
            line_height_ratio: 1.48,
            crisp_font_rendering: true,
            cursor_style: CursorStyleSetting::Bar,
            default_classic_mode: false,
            vim_mode: false,
            inline_suggestions: true,
            command_validation: true,
            show_block_duration: true,
            ssh_auto_warpify: true,
            sftp_follow_cwd: true,
            sftp_open_on_connect: false,
            window_list: WindowListPlace::default(),
            window_list_folded: false,
            windows_panel_w: WINDOWS_PANEL_W,
            hosts_panel_w: HOSTS_PANEL_W,
            ssh_nav_w: SSH_NAV_W,
            start_parts: StartPart::ALL.to_vec(),
            show_ssh_telemetry: true,
            monitor_place: MonitorPlace::default(),
            monitor_figures: MonitorFigure::USUAL.to_vec(),
            monitor_docked: false,
            monitor_order: MonitorSection::ALL.to_vec(),
            prod_safety_guard: true,
            notify_long_command_secs: 15,
            ssh_auto_reconnect: true,
            audit_prod_sessions: true,
            audit_retention_days: 30,
            ssh_agent_socket: String::new(),
            ssh_forward_agent_default: false,
            onboarding_completed: false,
            default_shell: String::new(),
            background: BackgroundSettings::default(),
            update_auto_check: true,
            skipped_update_version: None,
            mcp: McpConfig::default(),
            shortcuts: ShortcutMap::default(),
        }
    }
}

impl AppSettings {
    pub fn config_path() -> PathBuf {
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("my-terminal")
            .join("settings.json")
    }

    pub fn load() -> Self {
        term_core::load_config(&Self::config_path(), "偏好设置", |raw| {
            serde_json::from_str::<Self>(raw).ok()
        })
        .map(|mut s| {
            s.sanitize();
            s
        })
        .unwrap_or_default()
    }

    pub fn save(&self) {
        if let Ok(json) = serde_json::to_string_pretty(self) {
            term_core::save_config_async(Self::config_path(), json, false);
        }
    }

    pub fn sanitize(&mut self) {
        self.monitor_order = MonitorSection::complete(&self.monitor_order);
        self.monitor_figures = in_order(&MonitorFigure::ALL, &self.monitor_figures);
        self.start_parts = in_order(&StartPart::ALL, &self.start_parts);
        self.windows_panel_w = self
            .windows_panel_w
            .clamp(WINDOWS_PANEL_MIN_W, WINDOWS_PANEL_MAX_W);
        self.hosts_panel_w = self
            .hosts_panel_w
            .clamp(HOSTS_PANEL_MIN_W, HOSTS_PANEL_MAX_W);
        self.ssh_nav_w = self.ssh_nav_w.clamp(SSH_NAV_MIN_W, SSH_NAV_MAX_W);
        self.font_size = self.font_size.clamp(10.0, 24.0);
        self.line_height_ratio = self.line_height_ratio.clamp(1.2, 2.0);
        if self.font_family.trim().is_empty() {
            self.font_family = default_mono_font_family();
        }
        self.light_theme = normalize_legacy_theme_id(&self.light_theme, true);
        self.dark_theme = normalize_legacy_theme_id(&self.dark_theme, false);
        self.background.sanitize();
    }

    /// Resolve the active theme ID given whether macOS is currently in Dark appearance.
    pub fn resolve_theme_id(&self, system_is_dark: bool) -> &str {
        match self.theme_mode {
            ThemePreference::System => {
                if system_is_dark {
                    &self.dark_theme
                } else {
                    &self.light_theme
                }
            }
            ThemePreference::Light => &self.light_theme,
            ThemePreference::Dark => &self.dark_theme,
        }
    }

    pub fn line_height_px(&self) -> f32 {
        (self.font_size * self.line_height_ratio).round().max(15.0)
    }

    /// Build the curated developer font picker list:
    /// Always shows the 5 requested flagship programming fonts first (auto-matching local Nerd Font
    /// & CJK variants via macOS CoreText), followed by installed system monospace fonts.
    pub fn curated_mono_fonts(system_fonts: &[String]) -> Vec<FontOption> {
        struct CuratedSpec {
            label: &'static str,
            default_family: &'static str,
            aliases: &'static [&'static str],
            brew_cask: Option<&'static str>,
        }

        const FLAGSHIP: &[CuratedSpec] = &[
            CuratedSpec {
                label: "Maple Mono NF CN",
                default_family: "Maple Mono NF CN",
                aliases: &[
                    "Maple Mono NF CN",
                    "Maple Mono SC NF",
                    "Maple Mono NF",
                    "Maple Mono CN",
                    "Maple Mono",
                ],
                brew_cask: Some("font-maple-mono-nf-cn"),
            },
            CuratedSpec {
                label: "Sarasa Term SC",
                default_family: "Sarasa Term SC",
                aliases: &[
                    "Sarasa Term SC",
                    "Sarasa Term SC Nerd",
                    "Sarasa Term Slab SC",
                    "Sarasa Mono SC",
                    "Sarasa Fixed SC",
                ],
                brew_cask: Some("font-sarasa-gothic"),
            },
            CuratedSpec {
                label: "JetBrains Mono",
                default_family: "JetBrains Mono",
                aliases: &[
                    "JetBrainsMono Nerd Font",
                    "JetBrainsMono Nerd Font Mono",
                    "JetBrainsMono NF",
                    "JetBrains Mono",
                ],
                brew_cask: Some("font-jetbrains-mono-nerd-font"),
            },
            CuratedSpec {
                label: "Iosevka Nerd Font",
                default_family: "Iosevka Nerd Font",
                aliases: &[
                    "Iosevka Nerd Font",
                    "Iosevka Nerd Font Mono",
                    "IosevkaTerm Nerd Font",
                    "Iosevka Term",
                    "Iosevka",
                ],
                brew_cask: Some("font-iosevka-nerd-font"),
            },
            CuratedSpec {
                label: "Cascadia Code / CaskaydiaCove NF",
                default_family: "CaskaydiaCove Nerd Font",
                aliases: &[
                    "CaskaydiaCove Nerd Font",
                    "CaskaydiaCove NF",
                    "CaskaydiaCove Nerd Font Mono",
                    "Cascadia Code",
                    "Cascadia Mono",
                ],
                brew_cask: Some("font-caskaydia-cove-nerd-font"),
            },
        ];

        const SYSTEM_EXTRAS: &[&str] = &[
            "SF Mono",
            "Menlo",
            "Cascadia Mono",
            "Consolas",
            "Fira Code",
            "Hack",
            "MesloLGS NF",
            "Source Code Pro",
            "IBM Plex Mono",
            "Monaco",
        ];

        let mut out = Vec::new();
        let mut seen = Vec::new();

        for spec in FLAGSHIP {
            let found = spec.aliases.iter().find_map(|alias| {
                system_fonts
                    .iter()
                    .find(|f| f.eq_ignore_ascii_case(alias))
                    .cloned()
            });
            let installed = found.is_some();
            let family = found.unwrap_or_else(|| spec.default_family.to_string());
            seen.push(family.to_lowercase());
            out.push(FontOption {
                label: spec.label.to_string(),
                family,
                installed,
                brew_cask: spec.brew_cask,
            });
        }

        for &cand in SYSTEM_EXTRAS {
            if let Some(exact) = system_fonts.iter().find(|f| f.eq_ignore_ascii_case(cand)) {
                let low = exact.to_lowercase();
                if !seen.contains(&low) {
                    seen.push(low);
                    out.push(FontOption {
                        label: exact.clone(),
                        family: exact.clone(),
                        installed: true,
                        brew_cask: None,
                    });
                }
            }
        }

        if !out.iter().any(|f| f.installed) {
            let name = if cfg!(windows) { "Consolas" } else { "Menlo" };
            out.push(FontOption {
                label: name.to_string(),
                family: name.to_string(),
                installed: true,
                brew_cask: None,
            });
        }
        out
    }
}

fn normalize_legacy_theme_id(raw: &str, is_light: bool) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return if is_light {
            "solarized_light".to_string()
        } else {
            "solarized_dark".to_string()
        };
    }
    match trimmed {
        "warp_light" => "github_light".to_string(),
        "warp_dark" => "one_dark".to_string(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follow_system_and_forced_modes_resolve_expected_themes() {
        let mut s = AppSettings {
            theme_mode: ThemePreference::System,
            light_theme: "catppuccin_latte".to_string(),
            dark_theme: "tokyo_night".to_string(),
            ..Default::default()
        };
        assert_eq!(s.resolve_theme_id(false), "catppuccin_latte");
        assert_eq!(s.resolve_theme_id(true), "tokyo_night");

        s.theme_mode = ThemePreference::Light;
        assert_eq!(s.resolve_theme_id(true), "catppuccin_latte");

        s.theme_mode = ThemePreference::Dark;
        assert_eq!(s.resolve_theme_id(false), "tokyo_night");
    }

    #[test]
    fn legacy_settings_json_deserializes_with_system_defaults() {
        let raw = r#"{"theme": "solarized_light", "font_size": 15.0}"#;
        let parsed: AppSettings = serde_json::from_str(raw).expect("legacy json parses");
        assert_eq!(parsed.theme_mode, ThemePreference::System);
        assert_eq!(parsed.light_theme, "solarized_light");
        assert_eq!(parsed.dark_theme, "solarized_dark");
        assert!((parsed.font_size - 15.0).abs() < 0.01);
    }

    #[test]
    fn the_monitor_shows_every_part_once_whatever_is_stored() {
        use MonitorSection::*;
        let order = |stored: &str| {
            let raw = format!(r#"{{"font_size": 15.0, "monitor_order": {stored}}}"#);
            let mut parsed: AppSettings = serde_json::from_str(&raw).expect("settings");
            parsed.sanitize();
            // The other settings are not affected.
            assert!((parsed.font_size - 15.0).abs() < 0.01);
            parsed.monitor_order
        };
        assert_eq!(order("[]"), MonitorSection::ALL);
        assert_eq!(
            order(r#"["gpu", "disk"]"#),
            [Gpu, Disk, Cpu, Memory, Network, Processes]
        );
        // Twice the same, and one from a later version.
        assert_eq!(
            order(r#"["disk", "fans", "disk", "processes"]"#),
            [Disk, Processes, Cpu, Memory, Network, Gpu]
        );
        let mut settings = AppSettings::default();
        settings.monitor_order.swap(0, 3);
        let raw = serde_json::to_string(&settings).expect("json");
        let reread: AppSettings = serde_json::from_str(&raw).expect("settings");
        assert_eq!(reread.monitor_order, settings.monitor_order);
    }

    #[test]
    fn the_small_picture_survives_settings_of_another_version() {
        let read = |stored: &str| {
            let mut parsed: AppSettings = serde_json::from_str(stored).expect("settings");
            parsed.sanitize();
            (parsed.monitor_place, parsed.monitor_figures)
        };
        // From before there was one.
        let usual = (MonitorPlace::Sidebar, MonitorFigure::USUAL.to_vec());
        assert_eq!(read("{}"), usual);
        let raw = r#"{"monitor_place": "ceiling", "monitor_figures": ["load", "fans", "cpu"]}"#;
        let known = (
            MonitorPlace::Sidebar,
            vec![MonitorFigure::Cpu, MonitorFigure::Load],
        );
        assert_eq!(read(raw), known);
        assert_eq!(
            read(r#"{"monitor_place": "tab_bar", "monitor_figures": []}"#),
            (MonitorPlace::TabBar, Vec::new())
        );
    }

    #[test]
    fn a_new_window_shows_everything_unless_told_otherwise() {
        let read = |stored: &str| {
            let raw = format!(r#"{{"font_size": 15.0{stored}}}"#);
            let mut parsed: AppSettings = serde_json::from_str(&raw).expect("settings");
            parsed.sanitize();
            // The other settings are not affected.
            assert!((parsed.font_size - 15.0).abs() < 0.01);
            parsed.start_parts
        };
        // From before there was a choice.
        assert_eq!(read(""), StartPart::ALL);
        // Twice the same, and one from a later version.
        assert_eq!(
            read(r#", "start_parts": ["folders", "weather", "hosts", "folders"]"#),
            [StartPart::Hosts, StartPart::Folders]
        );
        // Nothing at all stays nothing.
        assert_eq!(read(r#", "start_parts": []"#), []);
    }

    #[test]
    fn windows_are_listed_at_the_left_unless_told_otherwise() {
        let read = |stored: &str| {
            let mut parsed: AppSettings = serde_json::from_str(stored).expect("settings");
            parsed.sanitize();
            (parsed.window_list, parsed.windows_panel_w)
        };
        let usual = (WindowListPlace::Side, WINDOWS_PANEL_W);
        // From before there was a choice, and from a later version with more of it.
        assert_eq!(read(r#"{"hosts_panel_w": 420.0}"#), usual);
        assert_eq!(read(r#"{"window_list": "right"}"#), usual);
        assert_eq!(
            read(r#"{"window_list": "top", "windows_panel_w": 9000.0}"#),
            (WindowListPlace::Top, WINDOWS_PANEL_MAX_W)
        );
    }

    #[test]
    fn curated_fonts_always_expose_five_flagship_options() {
        let sys = vec!["Menlo".to_string(), "JetBrainsMono Nerd Font".to_string()];
        let list = AppSettings::curated_mono_fonts(&sys);
        assert!(list.iter().any(|f| f.label == "Maple Mono NF CN"));
        assert!(list.iter().any(|f| f.label == "Sarasa Term SC"));
        let jb = list
            .iter()
            .find(|f| f.label == "JetBrains Mono")
            .expect("jb");
        assert!(jb.installed);
        assert_eq!(jb.family, "JetBrainsMono Nerd Font");
        assert!(list.iter().any(|f| f.label == "Iosevka Nerd Font"));
        assert!(
            list.iter()
                .any(|f| f.label == "Cascadia Code / CaskaydiaCove NF")
        );
    }

    #[test]
    fn legacy_update_server_url_field_is_ignored_cleanly() {
        let raw = r#"{"update_auto_check": false, "update_server_url": "https://legacy.example/releases"}"#;
        let mut parsed: AppSettings = serde_json::from_str(raw).expect("legacy settings");
        parsed.sanitize();
        assert!(!parsed.update_auto_check);
    }
}
