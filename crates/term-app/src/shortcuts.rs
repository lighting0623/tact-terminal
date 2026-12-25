use std::collections::BTreeMap;

use gpui::Keystroke;
use serde::{Deserialize, Serialize};

/// Normalized, serializable keyboard shortcut combination (macOS-first display symbols).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct KeyCombo {
    /// Normalized lowercase GPUI key name (e.g. `"k"`, `","`, `"left"`, `"enter"`, `"tab"`, `"f5"`).
    pub key: String,
    #[serde(default)]
    pub cmd: bool,
    #[serde(default)]
    pub ctrl: bool,
    #[serde(default)]
    pub alt: bool,
    #[serde(default)]
    pub shift: bool,
}

impl KeyCombo {
    pub fn new(key: &str, cmd: bool, ctrl: bool, alt: bool, shift: bool) -> Self {
        Self {
            key: normalize_key_name(key),
            cmd,
            ctrl,
            alt,
            shift,
        }
    }

    pub fn cmd(key: &str) -> Self {
        Self::new(key, true, false, false, false)
    }

    pub fn cmd_shift(key: &str) -> Self {
        Self::new(key, true, false, false, true)
    }

    pub fn cmd_alt(key: &str) -> Self {
        Self::new(key, true, false, true, false)
    }

    pub fn ctrl(key: &str) -> Self {
        Self::new(key, false, true, false, false)
    }

    pub fn ctrl_shift(key: &str) -> Self {
        Self::new(key, false, true, false, true)
    }

    pub fn ctrl_alt(key: &str) -> Self {
        Self::new(key, false, true, true, false)
    }

    pub fn alt(key: &str) -> Self {
        Self::new(key, false, false, true, false)
    }

    pub fn shift(key: &str) -> Self {
        Self::new(key, false, false, false, true)
    }

    pub fn plain(key: &str) -> Self {
        Self::new(key, false, false, false, false)
    }

    /// Convert a live GPUI `Keystroke` into a `KeyCombo`.
    /// Returns `None` for pure modifier presses (`Shift`, `Cmd`, `Ctrl`, `Alt`, etc.).
    pub fn from_gpui(ks: &Keystroke) -> Option<Self> {
        let norm = normalize_key_name(&ks.key);
        if is_modifier_only_key(&norm) || norm.is_empty() {
            return None;
        }
        Some(Self {
            key: norm,
            cmd: ks.modifiers.platform,
            ctrl: ks.modifiers.control,
            alt: ks.modifiers.alt,
            shift: ks.modifiers.shift,
        })
    }

    /// Guard against accidentally binding a bare printable character (like `a` or `1`)
    /// without `⌘`, `⌃`, or `⌥`, which would hijack normal typing in the terminal.
    pub fn is_safe_binding(&self) -> bool {
        if self.cmd || self.ctrl || self.alt {
            return true;
        }
        is_special_non_typing_key(&self.key)
    }

    /// Check whether a GPUI `Keystroke` matches this `KeyCombo`.
    pub fn matches_gpui(&self, ks: &Keystroke) -> bool {
        let Some(incoming) = Self::from_gpui(ks) else {
            return false;
        };
        if incoming == *self {
            return true;
        }
        // Convenience: `⌘+` (macOS) or `Ctrl++` (Windows/Linux) may arrive as Shift+= or +.
        if self.key == "="
            && !self.alt
            && !self.shift
            && ((self.cmd && !self.ctrl && incoming.cmd && !incoming.ctrl)
                || (self.ctrl && !self.cmd && incoming.ctrl && !incoming.cmd))
            && !incoming.alt
            && (incoming.key == "+" || (incoming.key == "=" && incoming.shift))
        {
            return true;
        }
        false
    }

    /// Human-readable shortcut label adapting to host OS (`⌘ ⇧ O` on macOS, `Ctrl+Shift+O` on Windows/Linux).
    pub fn display_label(&self) -> String {
        self.display_label_for_platform(cfg!(target_os = "macos"))
    }

    pub fn display_label_for_platform(&self, is_macos: bool) -> String {
        if is_macos {
            let mut parts: Vec<String> = Vec::new();
            if self.ctrl {
                parts.push("⌃".into());
            }
            if self.alt {
                parts.push("⌥".into());
            }
            if self.shift {
                parts.push("⇧".into());
            }
            if self.cmd {
                parts.push("⌘".into());
            }
            parts.push(display_key_token(&self.key));
            parts.join(" ")
        } else {
            let mut parts: Vec<String> = Vec::new();
            if self.ctrl {
                parts.push("Ctrl".into());
            }
            if self.alt {
                parts.push("Alt".into());
            }
            if self.shift {
                parts.push("Shift".into());
            }
            if self.cmd {
                parts.push("Win".into());
            }
            parts.push(display_key_token(&self.key));
            parts.join("+")
        }
    }

    /// Compact label for tight tooltips (`⌘⇧O` on macOS, `Ctrl+Shift+O` on Windows/Linux).
    pub fn compact_label(&self) -> String {
        self.compact_label_for_platform(cfg!(target_os = "macos"))
    }

    pub fn compact_label_for_platform(&self, is_macos: bool) -> String {
        if is_macos {
            let mut out = String::new();
            if self.ctrl {
                out.push('⌃');
            }
            if self.alt {
                out.push('⌥');
            }
            if self.shift {
                out.push('⇧');
            }
            if self.cmd {
                out.push('⌘');
            }
            out.push_str(&display_key_token(&self.key));
            out
        } else {
            self.display_label_for_platform(false)
        }
    }
}

/// Logical grouping of customizable shortcuts shown in Settings -> 快捷键设置.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShortcutGroup {
    Navigation,
    TabsPanes,
    Terminal,
    Editor,
    Appearance,
}

impl ShortcutGroup {
    pub const ALL: [ShortcutGroup; 5] = [
        ShortcutGroup::Navigation,
        ShortcutGroup::TabsPanes,
        ShortcutGroup::Terminal,
        ShortcutGroup::Editor,
        ShortcutGroup::Appearance,
    ];

    pub fn title(self) -> &'static str {
        match self {
            ShortcutGroup::Navigation => "导航与工作区",
            ShortcutGroup::TabsPanes => "窗口与分屏",
            ShortcutGroup::Terminal => "终端与命令块",
            ShortcutGroup::Editor => "编辑与补全",
            ShortcutGroup::Appearance => "字体与外观",
        }
    }
}

/// Every user-customizable keyboard shortcut across the application.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShortcutAction {
    // 1. Navigation & Workspaces
    OpenSettings,
    ToggleSpacesOverview,
    PrevSpace,
    NextSpace,
    OpenSshManager,
    QuickConnect,
    ToggleSshSidebar,
    ToggleSftpDrawer,
    OpenSnippets,
    // 2. Tabs & Split Panes
    NewWindow,
    NewTab,
    PrevTab,
    NextTab,
    ClosePane,
    CloseTab,
    SplitHorizontal,
    SplitVertical,
    ToggleBroadcast,
    PrevPane,
    NextPane,
    // 3. Terminal & Blocks
    Copy,
    Paste,
    FilterBlocks,
    JumpPrevBlock,
    JumpNextBlock,
    ClearBlocks,
    ToggleClassicMode,
    ToggleVimMode,
    // 4. Editor, History & Completions
    HistorySearch,
    TriggerCompletion,
    AcceptSuggestion,
    AcceptSuggestionWord,
    InsertNewline,
    // 5. Font & Theme
    FontZoomIn,
    FontZoomOut,
    FontZoomReset,
    ToggleTheme,
}

impl ShortcutAction {
    pub const ALL: [ShortcutAction; 37] = [
        ShortcutAction::OpenSettings,
        ShortcutAction::ToggleSpacesOverview,
        ShortcutAction::PrevSpace,
        ShortcutAction::NextSpace,
        ShortcutAction::OpenSshManager,
        ShortcutAction::QuickConnect,
        ShortcutAction::ToggleSshSidebar,
        ShortcutAction::ToggleSftpDrawer,
        ShortcutAction::OpenSnippets,
        ShortcutAction::NewWindow,
        ShortcutAction::NewTab,
        ShortcutAction::PrevTab,
        ShortcutAction::NextTab,
        ShortcutAction::ClosePane,
        ShortcutAction::CloseTab,
        ShortcutAction::SplitHorizontal,
        ShortcutAction::SplitVertical,
        ShortcutAction::ToggleBroadcast,
        ShortcutAction::PrevPane,
        ShortcutAction::NextPane,
        ShortcutAction::Copy,
        ShortcutAction::Paste,
        ShortcutAction::FilterBlocks,
        ShortcutAction::JumpPrevBlock,
        ShortcutAction::JumpNextBlock,
        ShortcutAction::ClearBlocks,
        ShortcutAction::ToggleClassicMode,
        ShortcutAction::ToggleVimMode,
        ShortcutAction::HistorySearch,
        ShortcutAction::TriggerCompletion,
        ShortcutAction::AcceptSuggestion,
        ShortcutAction::AcceptSuggestionWord,
        ShortcutAction::InsertNewline,
        ShortcutAction::FontZoomIn,
        ShortcutAction::FontZoomOut,
        ShortcutAction::FontZoomReset,
        ShortcutAction::ToggleTheme,
    ];

    pub fn group(self) -> ShortcutGroup {
        match self {
            Self::OpenSettings
            | Self::ToggleSpacesOverview
            | Self::PrevSpace
            | Self::NextSpace
            | Self::OpenSshManager
            | Self::QuickConnect
            | Self::ToggleSshSidebar
            | Self::ToggleSftpDrawer
            | Self::OpenSnippets => ShortcutGroup::Navigation,

            Self::NewWindow
            | Self::NewTab
            | Self::PrevTab
            | Self::NextTab
            | Self::ClosePane
            | Self::CloseTab
            | Self::SplitHorizontal
            | Self::SplitVertical
            | Self::ToggleBroadcast
            | Self::PrevPane
            | Self::NextPane => ShortcutGroup::TabsPanes,

            Self::Copy
            | Self::Paste
            | Self::FilterBlocks
            | Self::JumpPrevBlock
            | Self::JumpNextBlock
            | Self::ClearBlocks
            | Self::ToggleClassicMode
            | Self::ToggleVimMode => ShortcutGroup::Terminal,

            Self::HistorySearch
            | Self::TriggerCompletion
            | Self::AcceptSuggestion
            | Self::AcceptSuggestionWord
            | Self::InsertNewline => ShortcutGroup::Editor,

            Self::FontZoomIn | Self::FontZoomOut | Self::FontZoomReset | Self::ToggleTheme => {
                ShortcutGroup::Appearance
            }
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::OpenSettings => "偏好设置",
            Self::ToggleSpacesOverview => "全部工作区",
            Self::PrevSpace => "上一个工作区",
            Self::NextSpace => "下一个工作区",
            Self::OpenSshManager => "主机管理",
            Self::QuickConnect => "命令面板",
            Self::ToggleSshSidebar => "侧边栏",
            Self::ToggleSftpDrawer => "SFTP 面板",
            Self::OpenSnippets => "命令模板",
            Self::NewWindow => "新建独立窗口",
            Self::NewTab => "新建窗口",
            Self::PrevTab => "上一个窗口",
            Self::NextTab => "下一个窗口",
            Self::ClosePane => "关闭当前窗格",
            Self::CloseTab => "关闭窗口",
            Self::SplitHorizontal => "左右分屏",
            Self::SplitVertical => "上下分屏",
            Self::ToggleBroadcast => "同时发送",
            Self::PrevPane => "上一个窗格",
            Self::NextPane => "下一个窗格",
            Self::Copy => "复制",
            Self::Paste => "粘贴",
            Self::FilterBlocks => "查找",
            Self::JumpPrevBlock => "上一个命令块",
            Self::JumpNextBlock => "下一个命令块",
            Self::ClearBlocks => "清空输出",
            Self::ToggleClassicMode => "经典模式",
            Self::ToggleVimMode => "Vim 模式",
            Self::HistorySearch => "搜索历史命令",
            Self::TriggerCompletion => "补全",
            Self::AcceptSuggestion => "采用整条建议",
            Self::AcceptSuggestionWord => "采用建议的下一个词",
            Self::InsertNewline => "输入框换行",
            Self::FontZoomIn => "放大字号",
            Self::FontZoomOut => "缩小字号",
            Self::FontZoomReset => "重置字号",
            Self::ToggleTheme => "切换浅色和深色外观",
        }
    }

    pub fn default_combo(self) -> Option<KeyCombo> {
        self.default_combo_for_platform(cfg!(target_os = "macos"))
    }

    pub fn default_combo_for_platform(self, is_macos: bool) -> Option<KeyCombo> {
        if is_macos {
            match self {
                Self::OpenSettings => Some(KeyCombo::cmd(",")),
                Self::ToggleSpacesOverview => Some(KeyCombo::alt("s")),
                Self::PrevSpace => Some(KeyCombo::new("left", true, true, false, false)),
                Self::NextSpace => Some(KeyCombo::new("right", true, true, false, false)),
                Self::OpenSshManager => Some(KeyCombo::cmd_shift("s")),
                Self::QuickConnect => Some(KeyCombo::cmd("k")),
                Self::ToggleSshSidebar => Some(KeyCombo::cmd("b")),
                Self::ToggleSftpDrawer => Some(KeyCombo::cmd("e")),
                Self::OpenSnippets => Some(KeyCombo::cmd_shift("p")),
                Self::NewWindow => Some(KeyCombo::cmd("n")),
                Self::NewTab => Some(KeyCombo::cmd("t")),
                Self::PrevTab => Some(KeyCombo::cmd_alt("left")),
                Self::NextTab => Some(KeyCombo::cmd_alt("right")),
                Self::ClosePane => Some(KeyCombo::cmd("w")),
                Self::CloseTab => Some(KeyCombo::cmd_shift("w")),
                Self::SplitHorizontal => Some(KeyCombo::cmd("d")),
                Self::SplitVertical => Some(KeyCombo::cmd_shift("d")),
                Self::ToggleBroadcast => Some(KeyCombo::cmd_shift("i")),
                Self::PrevPane => Some(KeyCombo::cmd("[")),
                Self::NextPane => Some(KeyCombo::cmd("]")),
                Self::Copy => Some(KeyCombo::cmd("c")),
                Self::Paste => Some(KeyCombo::cmd("v")),
                Self::FilterBlocks => Some(KeyCombo::cmd("f")),
                Self::JumpPrevBlock => Some(KeyCombo::cmd("up")),
                Self::JumpNextBlock => Some(KeyCombo::cmd("down")),
                Self::ClearBlocks => Some(KeyCombo::cmd_shift("k")),
                Self::ToggleClassicMode => Some(KeyCombo::cmd_shift("l")),
                Self::ToggleVimMode => None,
                Self::HistorySearch => Some(KeyCombo::ctrl("r")),
                Self::TriggerCompletion => Some(KeyCombo::plain("tab")),
                Self::AcceptSuggestion => Some(KeyCombo::plain("right")),
                Self::AcceptSuggestionWord => Some(KeyCombo::alt("right")),
                Self::InsertNewline => Some(KeyCombo::shift("enter")),
                Self::FontZoomIn => Some(KeyCombo::cmd("=")),
                Self::FontZoomOut => Some(KeyCombo::cmd("-")),
                Self::FontZoomReset => Some(KeyCombo::cmd("0")),
                Self::ToggleTheme => None,
            }
        } else {
            // Windows / Linux ergonomic defaults: Ctrl+Shift avoids colliding with terminal SIGINT/EOF (Ctrl+C/Ctrl+D).
            match self {
                Self::OpenSettings => Some(KeyCombo::ctrl(",")),
                Self::ToggleSpacesOverview => Some(KeyCombo::alt("s")),
                Self::PrevSpace => Some(KeyCombo::new("left", false, true, true, true)),
                Self::NextSpace => Some(KeyCombo::new("right", false, true, true, true)),
                Self::OpenSshManager => Some(KeyCombo::ctrl_shift("s")),
                Self::QuickConnect => Some(KeyCombo::ctrl_shift("k")),
                Self::ToggleSshSidebar => Some(KeyCombo::ctrl_shift("b")),
                Self::ToggleSftpDrawer => Some(KeyCombo::ctrl_shift("e")),
                Self::OpenSnippets => Some(KeyCombo::ctrl_shift("p")),
                Self::NewWindow => Some(KeyCombo::ctrl_shift("n")),
                Self::NewTab => Some(KeyCombo::ctrl_shift("t")),
                Self::PrevTab => Some(KeyCombo::ctrl_alt("left")),
                Self::NextTab => Some(KeyCombo::ctrl_alt("right")),
                Self::ClosePane => Some(KeyCombo::ctrl_shift("w")),
                Self::CloseTab => Some(KeyCombo::ctrl_alt("w")),
                Self::SplitHorizontal => Some(KeyCombo::ctrl_shift("d")),
                Self::SplitVertical => Some(KeyCombo::ctrl_alt("d")),
                Self::ToggleBroadcast => Some(KeyCombo::ctrl_shift("i")),
                Self::PrevPane => Some(KeyCombo::ctrl_alt("[")),
                Self::NextPane => Some(KeyCombo::ctrl_alt("]")),
                Self::Copy => Some(KeyCombo::ctrl_shift("c")),
                Self::Paste => Some(KeyCombo::ctrl_shift("v")),
                Self::FilterBlocks => Some(KeyCombo::ctrl_shift("f")),
                Self::JumpPrevBlock => Some(KeyCombo::ctrl_shift("up")),
                Self::JumpNextBlock => Some(KeyCombo::ctrl_shift("down")),
                Self::ClearBlocks => Some(KeyCombo::ctrl_shift("x")),
                Self::ToggleClassicMode => Some(KeyCombo::ctrl_shift("l")),
                Self::ToggleVimMode => None,
                Self::HistorySearch => Some(KeyCombo::ctrl("r")),
                Self::TriggerCompletion => Some(KeyCombo::plain("tab")),
                Self::AcceptSuggestion => Some(KeyCombo::plain("right")),
                Self::AcceptSuggestionWord => Some(KeyCombo::alt("right")),
                Self::InsertNewline => Some(KeyCombo::shift("enter")),
                Self::FontZoomIn => Some(KeyCombo::ctrl("=")),
                Self::FontZoomOut => Some(KeyCombo::ctrl("-")),
                Self::FontZoomReset => Some(KeyCombo::ctrl("0")),
                Self::ToggleTheme => None,
            }
        }
    }
}

/// Persistent user shortcut overrides layered on top of built-in defaults.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShortcutMap {
    /// Only customized or explicitly unbound (`None`) actions are stored here,
    /// so adding new default shortcuts in future versions never overwrites user configs.
    pub overrides: BTreeMap<ShortcutAction, Option<KeyCombo>>,
}

impl ShortcutMap {
    pub fn get(&self, action: ShortcutAction) -> Option<KeyCombo> {
        match self.overrides.get(&action) {
            Some(opt) => opt.clone(),
            None => action.default_combo(),
        }
    }

    pub fn set(&mut self, action: ShortcutAction, combo: Option<KeyCombo>) {
        if combo == action.default_combo() {
            self.overrides.remove(&action);
        } else {
            self.overrides.insert(action, combo);
        }
    }

    pub fn reset_one(&mut self, action: ShortcutAction) {
        self.overrides.remove(&action);
    }

    pub fn reset_all(&mut self) {
        self.overrides.clear();
    }

    pub fn is_customized(&self, action: ShortcutAction) -> bool {
        self.overrides.contains_key(&action)
    }

    pub fn customized_count(&self) -> usize {
        self.overrides.len()
    }

    pub fn matches(&self, action: ShortcutAction, ks: &Keystroke) -> bool {
        self.get(action).is_some_and(|c| c.matches_gpui(ks))
    }

    /// Match the first action in a slice whose active shortcut matches `ks`.
    pub fn match_any(&self, actions: &[ShortcutAction], ks: &Keystroke) -> Option<ShortcutAction> {
        actions.iter().copied().find(|&a| self.matches(a, ks))
    }

    /// Check if `combo` is already assigned to another action (excluding `exclude`).
    pub fn find_conflict(
        &self,
        combo: &KeyCombo,
        exclude: ShortcutAction,
    ) -> Option<ShortcutAction> {
        ShortcutAction::ALL
            .into_iter()
            .find(|&a| a != exclude && self.get(a).as_ref() == Some(combo))
    }

    /// Display label for Settings keycaps (e.g. `"⌘ ⇧ O"` or `"未绑定"`).
    pub fn display_label(&self, action: ShortcutAction) -> String {
        self.get(action)
            .map(|c| c.display_label())
            .unwrap_or_else(|| "未绑定".to_string())
    }

    /// Compact suffix for tooltips (e.g. `" (⌘⇧O)"` or `""` if unbound).
    pub fn tooltip_suffix(&self, action: ShortcutAction) -> String {
        self.get(action)
            .map(|c| format!(" ({})", c.compact_label()))
            .unwrap_or_default()
    }
}

fn normalize_key_name(raw: &str) -> String {
    let lower = raw.trim().to_lowercase();
    match lower.as_str() {
        " " => "space".into(),
        "return" => "enter".into(),
        "arrowleft" => "left".into(),
        "arrowright" => "right".into(),
        "arrowup" => "up".into(),
        "arrowdown" => "down".into(),
        "esc" => "escape".into(),
        other => other.to_string(),
    }
}

fn is_modifier_only_key(key: &str) -> bool {
    matches!(
        key,
        "shift"
            | "control"
            | "ctrl"
            | "alt"
            | "option"
            | "platform"
            | "cmd"
            | "command"
            | "meta"
            | "super"
            | "capslock"
            | "fn"
            | "function"
    )
}

fn is_special_non_typing_key(key: &str) -> bool {
    matches!(
        key,
        "tab"
            | "enter"
            | "left"
            | "right"
            | "up"
            | "down"
            | "home"
            | "end"
            | "pageup"
            | "pagedown"
            | "f1"
            | "f2"
            | "f3"
            | "f4"
            | "f5"
            | "f6"
            | "f7"
            | "f8"
            | "f9"
            | "f10"
            | "f11"
            | "f12"
    )
}

fn display_key_token(key: &str) -> String {
    match key {
        "left" => "←".into(),
        "right" => "→".into(),
        "up" => "↑".into(),
        "down" => "↓".into(),
        "enter" => "Enter".into(),
        "tab" => "Tab".into(),
        "space" => "Space".into(),
        "backspace" => "⌫".into(),
        "delete" => "⌦".into(),
        "escape" => "Esc".into(),
        "home" => "Home".into(),
        "end" => "End".into(),
        "pageup" => "PgUp".into(),
        "pagedown" => "PgDn".into(),
        "=" => "+".into(),
        other => other.to_uppercase(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcut_overrides_conflict_and_roundtrip_work() {
        let mut map = ShortcutMap::default();
        assert_eq!(map.customized_count(), 0);
        let expected_qc = if cfg!(target_os = "macos") {
            KeyCombo::cmd("k")
        } else {
            KeyCombo::ctrl_shift("k")
        };
        assert_eq!(
            map.get(ShortcutAction::QuickConnect),
            Some(expected_qc.clone())
        );
        assert_eq!(
            map.display_label(ShortcutAction::ToggleSpacesOverview),
            if cfg!(target_os = "macos") {
                "⌥ S"
            } else {
                "Alt+S"
            }
        );

        // Conflict detection catches existing binding
        let conflict = map.find_conflict(&expected_qc, ShortcutAction::OpenSnippets);
        assert_eq!(conflict, Some(ShortcutAction::QuickConnect));

        // Customize & persist via JSON
        let custom = KeyCombo::cmd_shift("g");
        map.set(ShortcutAction::ToggleSpacesOverview, Some(custom.clone()));
        assert!(map.is_customized(ShortcutAction::ToggleSpacesOverview));
        assert_eq!(map.get(ShortcutAction::ToggleSpacesOverview), Some(custom));

        let json = serde_json::to_string(&map).expect("serialize");
        let parsed: ShortcutMap = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(parsed, map);

        // Unbind a shortcut
        map.set(ShortcutAction::QuickConnect, None);
        assert_eq!(map.get(ShortcutAction::QuickConnect), None);
        assert_eq!(map.display_label(ShortcutAction::QuickConnect), "未绑定");

        // Reset restores defaults
        map.reset_all();
        assert_eq!(map.customized_count(), 0);
        assert_eq!(map.get(ShortcutAction::QuickConnect), Some(expected_qc));
    }

    #[test]
    fn safe_binding_blocks_bare_letters_but_allows_arrows_and_modifiers() {
        assert!(!KeyCombo::plain("a").is_safe_binding());
        assert!(!KeyCombo::shift("k").is_safe_binding());
        assert!(KeyCombo::cmd("a").is_safe_binding());
        assert!(KeyCombo::ctrl("r").is_safe_binding());
        assert!(KeyCombo::plain("tab").is_safe_binding());
        assert!(KeyCombo::plain("right").is_safe_binding());
        assert!(KeyCombo::shift("enter").is_safe_binding());
        assert!(KeyCombo::plain("f5").is_safe_binding());
    }

    #[test]
    fn default_shortcuts_have_no_conflicts_and_tabs_use_opt_cmd_arrows() {
        let map = ShortcutMap::default();
        if cfg!(target_os = "macos") {
            assert_eq!(
                map.get(ShortcutAction::PrevTab),
                Some(KeyCombo::cmd_alt("left"))
            );
            assert_eq!(
                map.get(ShortcutAction::NextTab),
                Some(KeyCombo::cmd_alt("right"))
            );
            assert_eq!(map.display_label(ShortcutAction::PrevTab), "⌥ ⌘ ←");
            assert_eq!(map.display_label(ShortcutAction::NextTab), "⌥ ⌘ →");
        } else {
            assert_eq!(
                map.get(ShortcutAction::PrevTab),
                Some(KeyCombo::ctrl_alt("left"))
            );
            assert_eq!(
                map.get(ShortcutAction::NextTab),
                Some(KeyCombo::ctrl_alt("right"))
            );
            assert_eq!(map.display_label(ShortcutAction::PrevTab), "Ctrl+Alt+←");
            assert_eq!(map.display_label(ShortcutAction::NextTab), "Ctrl+Alt+→");
        }
        for action in ShortcutAction::ALL {
            if let Some(combo) = map.get(action) {
                assert_eq!(
                    map.find_conflict(&combo, action),
                    None,
                    "default conflict for {action:?}"
                );
            }
        }
    }

    #[test]
    fn windows_default_shortcuts_have_no_conflicts_and_avoid_ctrl_sigint() {
        let mut seen = std::collections::HashMap::new();
        for action in ShortcutAction::ALL {
            if let Some(combo) = action.default_combo_for_platform(false)
                && let Some(prev) = seen.insert(combo.clone(), action)
            {
                panic!(
                    "Windows default shortcut conflict between {prev:?} and {action:?}: {combo:?}"
                );
            }
        }
        let copy = ShortcutAction::Copy
            .default_combo_for_platform(false)
            .expect("windows copy");
        assert_eq!(copy, KeyCombo::ctrl_shift("c"));
        assert_eq!(copy.display_label_for_platform(false), "Ctrl+Shift+C");
        assert_ne!(copy, KeyCombo::ctrl("c"));

        let prev_tab = ShortcutAction::PrevTab
            .default_combo_for_platform(false)
            .expect("windows prev tab");
        assert_eq!(prev_tab.display_label_for_platform(false), "Ctrl+Alt+←");
    }
}
