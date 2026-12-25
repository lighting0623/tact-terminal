use gpui::{Context, Div, FontWeight, MouseButton, div, prelude::*, px};
use term_ssh::{HostProtocol, SshHostProfile};
use uuid::Uuid;

use crate::icons::{Icons, icon};
use crate::modals::{ActiveModal, QuickConnectState, SettingsCategory, WorkspacePage};
use crate::shortcuts::ShortcutAction;
use crate::side_panels::SidePanel;
use crate::spaces::parse_hex_rgb;
use crate::tab::SplitLayout;
use crate::text_field::Field;
use crate::theme::ThemeSpec;
use crate::ui;
use crate::workspace::WorkspaceView;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PaletteCategory {
    #[default]
    All,
    Windows,
    Hosts,
    Spaces,
    Snippets,
    Actions,
    Themes,
}

impl PaletteCategory {
    pub const ALL: [PaletteCategory; 7] = [
        PaletteCategory::All,
        PaletteCategory::Windows,
        PaletteCategory::Hosts,
        PaletteCategory::Spaces,
        PaletteCategory::Snippets,
        PaletteCategory::Actions,
        PaletteCategory::Themes,
    ];

    pub fn label(self) -> &'static str {
        match self {
            PaletteCategory::All => "全部",
            PaletteCategory::Windows => "窗口",
            PaletteCategory::Hosts => "主机",
            PaletteCategory::Spaces => "工作区",
            PaletteCategory::Snippets => "模板",
            PaletteCategory::Actions => "操作",
            PaletteCategory::Themes => "主题",
        }
    }

    /// Typed first, it narrows the list down as well.
    fn prefix(self) -> Option<char> {
        match self {
            PaletteCategory::All | PaletteCategory::Windows => None,
            PaletteCategory::Hosts => Some('@'),
            PaletteCategory::Spaces => Some('#'),
            PaletteCategory::Snippets => Some('$'),
            PaletteCategory::Actions => Some('>'),
            PaletteCategory::Themes => Some('~'),
        }
    }

    pub fn next(self) -> Self {
        let idx = Self::ALL.iter().position(|&c| c == self).unwrap_or(0);
        Self::ALL[(idx + 1) % Self::ALL.len()]
    }

    pub fn prev(self) -> Self {
        let idx = Self::ALL.iter().position(|&c| c == self).unwrap_or(0);
        Self::ALL[(idx + Self::ALL.len() - 1) % Self::ALL.len()]
    }
}

#[derive(Clone, Debug)]
pub enum PaletteItemKind {
    /// The tab with this id.
    GoToWindow(Uuid),
    ConnectHost(Box<SshHostProfile>),
    SwitchSpace(Uuid),
    NewSpace,
    RunSnippet(String),
    ApplyTheme(Box<ThemeSpec>),
    Action(PaletteAction),
}

struct ActionDef {
    title: &'static str,
    detail: &'static str,
    icon: &'static [u8],
    /// What else it is found by.
    keywords: &'static str,
    shortcut: Option<ShortcutAction>,
    action: PaletteAction,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaletteAction {
    NewWindow,
    NewTab,
    PrevTab,
    NextTab,
    SplitHorizontal,
    SplitVertical,
    ToggleBroadcast,
    ToggleSshSidebar,
    ToggleSftpDrawer,
    ToggleClassicMode,
    ToggleVimMode,
    ToggleMonitorPopover,
    ExportMarkdown,
    OpenSshManager,
    OpenTunnels,
    OpenFleetRun,
    OpenContainers,
    OpenSnippets,
    OpenSpacesOverview,
    OpenSettings(SettingsCategory),
    CheckUpdates,
    OpenWelcome,
    ToggleThemeMode,
    ClearBlocks,
}

#[derive(Clone, Debug)]
pub struct PaletteItem {
    /// What it is, where different things are listed together.
    pub kind_label: &'static str,
    /// Stands in front of it, unless it has a colour of its own.
    pub icon: &'static [u8],
    pub title: String,
    pub subtitle: String,
    pub shortcut_hint: Option<String>,
    pub accent_dot: Option<u32>,
    pub kind: PaletteItemKind,
    pub score: i32,
}

/// The category that a prefix in `raw` stands for, or the `chosen` one, and what to look for in it.
pub fn parse_palette_query(raw: &str, chosen: PaletteCategory) -> (PaletteCategory, &str) {
    let text = raw.trim();
    PaletteCategory::ALL
        .into_iter()
        .find_map(|category| {
            let rest = text.strip_prefix(category.prefix()?)?;
            Some((category, rest.trim()))
        })
        .unwrap_or((chosen, text))
}

/// Lightweight case-insensitive substring + subsequence fuzzy scorer.
/// Higher score = stronger match; returns `None` if query characters do not match in order.
pub fn fuzzy_score(haystack: &str, query: &str) -> Option<i32> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Some(0);
    }
    let h = haystack.to_lowercase();
    if h == q {
        return Some(1000);
    }
    if h.starts_with(&q) {
        return Some(820 - (h.len().saturating_sub(q.len()) as i32).min(120));
    }
    if let Some(pos) = h.find(&q) {
        let boundary_bonus = if pos == 0
            || h.as_bytes()
                .get(pos - 1)
                .is_some_and(|&b| matches!(b, b' ' | b'-' | b'_' | b'/' | b'.'))
        {
            80
        } else {
            0
        };
        return Some(640 + boundary_bonus - (pos as i32).min(120));
    }
    // Subsequence match
    let mut score = 300i32;
    let mut hi = h.chars();
    let mut consecutive = 0i32;
    for qc in q.chars() {
        let mut found = false;
        for (skipped, hc) in hi.by_ref().enumerate() {
            if hc == qc {
                found = true;
                consecutive += 1;
                score += 18 + (consecutive * 6).min(30) - (skipped as i32).min(14);
                break;
            }
            consecutive = 0;
        }
        if !found {
            return None;
        }
    }
    Some(score)
}

impl WorkspaceView {
    pub fn open_command_palette(&mut self, category: PaletteCategory, cx: &mut Context<Self>) {
        self.ime_marked_text = None;
        self.tools_menu_open = false;
        self.space_popover_open = false;
        self.palette_scroll_handle
            .set_offset(gpui::point(px(0.0), px(0.0)));
        self.modal_anim_seq = self.modal_anim_seq.wrapping_add(1);
        self.modal = ActiveModal::QuickConnect(QuickConnectState {
            query: String::new(),
            selected: 0,
            category,
        });
        cx.notify();
    }

    pub fn build_palette_items(&self, qc: &QuickConnectState) -> Vec<PaletteItem> {
        let (cat, needle) = parse_palette_query(&qc.query, qc.category);
        let mut items: Vec<PaletteItem> = Vec::new();
        let sc = &self.settings.shortcuts;

        if matches!(cat, PaletteCategory::All | PaletteCategory::Windows) {
            items.extend(self.windows_found(cat, needle));
        }
        if matches!(cat, PaletteCategory::All | PaletteCategory::Hosts) {
            items.extend(self.address_typed(needle));
        }

        // 1. SSH / RDP Hosts (highest priority when query is empty or matches host name/IP)
        if matches!(cat, PaletteCategory::All | PaletteCategory::Hosts) {
            let hosts = self.host_store.read().all_hosts();
            for h in hosts {
                let search_blob = format!(
                    "{} {} {} {} {}",
                    h.name,
                    h.host,
                    h.user,
                    h.group,
                    h.target_asset.as_deref().unwrap_or("")
                );
                if let Some(base) = fuzzy_score(&search_blob, needle) {
                    let boost = if needle.is_empty() { 260 } else { 140 };
                    let is_rdp = h.protocol == HostProtocol::Rdp;
                    items.push(PaletteItem {
                        kind_label: if is_rdp { "RDP" } else { "SSH" },
                        icon: if is_rdp {
                            Icons::MONITOR
                        } else {
                            Icons::SERVER
                        },
                        title: h.name.clone(),
                        subtitle: format!("{} · {}", h.display_address(), h.group),
                        shortcut_hint: None,
                        accent_dot: None,
                        kind: PaletteItemKind::ConnectHost(Box::new(h)),
                        score: base + boost,
                    });
                }
            }
        }

        // 2. Workspaces (Spaces)
        if matches!(cat, PaletteCategory::All | PaletteCategory::Spaces) {
            for (idx, sp) in self.spaces.iter().enumerate() {
                let search_blob = format!(
                    "{} {} 工作区 space",
                    sp.name,
                    sp.bound_group.as_deref().unwrap_or("")
                );
                if let Some(base) = fuzzy_score(&search_blob, needle) {
                    let sub = match (&sp.bound_group, idx == self.active_space) {
                        (_, true) => "当前工作区".to_string(),
                        (Some(group), false) => format!("绑定分组 · {group}"),
                        (None, false) => "切换到这个工作区".to_string(),
                    };
                    items.push(PaletteItem {
                        kind_label: "工作区",
                        icon: Icons::SPACES_GRID,
                        title: sp.name.clone(),
                        subtitle: sub,
                        shortcut_hint: None,
                        accent_dot: Some(parse_hex_rgb(&sp.color_hex, 0x268bd2)),
                        kind: PaletteItemKind::SwitchSpace(sp.id),
                        score: base + 90,
                    });
                }
            }
            if let Some(base) = fuzzy_score("新建工作区 new workspace space", needle) {
                items.push(PaletteItem {
                    kind_label: "工作区",
                    icon: Icons::PLUS,
                    title: "新建工作区…".into(),
                    subtitle: "另放一组窗口".into(),
                    shortcut_hint: None,
                    accent_dot: None,
                    kind: PaletteItemKind::NewSpace,
                    score: base + 55,
                });
            }
        }

        // 3. Snippets
        if matches!(cat, PaletteCategory::All | PaletteCategory::Snippets) {
            let snips = self.snippet_store.read().search("");
            for sn in snips {
                let blob = format!(
                    "{} {} {} {}",
                    sn.name,
                    sn.command,
                    sn.category,
                    sn.tags.join(" ")
                );
                if let Some(base) = fuzzy_score(&blob, needle) {
                    items.push(PaletteItem {
                        kind_label: "模板",
                        icon: Icons::SNIPPET,
                        title: sn.name.clone(),
                        subtitle: sn.command.clone(),
                        shortcut_hint: None,
                        accent_dot: None,
                        kind: PaletteItemKind::RunSnippet(sn.command),
                        score: base + 65,
                    });
                }
            }
        }

        // 4. Built-in Actions
        if matches!(cat, PaletteCategory::All | PaletteCategory::Actions) {
            const ACTION_DEFS: &[ActionDef] = &[
                ActionDef {
                    title: "新建独立窗口",
                    detail: "再开一个 Tact，窗口各管各的",
                    icon: Icons::PLUS,
                    keywords: "new window 窗口 打开独立终端窗口",
                    shortcut: Some(ShortcutAction::NewWindow),
                    action: PaletteAction::NewWindow,
                },
                ActionDef {
                    title: "新建窗口",
                    detail: "打开新的本地终端",
                    icon: Icons::PLUS,
                    keywords: "new tab terminal 标签页 打开新的本地终端",
                    shortcut: Some(ShortcutAction::NewTab),
                    action: PaletteAction::NewTab,
                },
                ActionDef {
                    title: "上一个窗口",
                    detail: "切换到前一个打开的窗口",
                    icon: Icons::ARROW_LEFT,
                    keywords: "prev tab left 标签页 切换",
                    shortcut: Some(ShortcutAction::PrevTab),
                    action: PaletteAction::PrevTab,
                },
                ActionDef {
                    title: "下一个窗口",
                    detail: "切换到后一个打开的窗口",
                    icon: Icons::ARROW_RIGHT,
                    keywords: "next tab right 标签页 切换",
                    shortcut: Some(ShortcutAction::NextTab),
                    action: PaletteAction::NextTab,
                },
                ActionDef {
                    title: "左右分屏",
                    detail: "向右拆分终端窗格",
                    icon: Icons::SPLIT_H,
                    keywords: "split horizontal right 水平分屏 向右拆分终端窗格",
                    shortcut: Some(ShortcutAction::SplitHorizontal),
                    action: PaletteAction::SplitHorizontal,
                },
                ActionDef {
                    title: "上下分屏",
                    detail: "向下拆分终端窗格",
                    icon: Icons::SPLIT_V,
                    keywords: "split vertical down 垂直分屏 向下拆分终端窗格",
                    shortcut: Some(ShortcutAction::SplitVertical),
                    action: PaletteAction::SplitVertical,
                },
                ActionDef {
                    title: "同时发送",
                    detail: "把输入的命令同时发送到多个窗口",
                    icon: Icons::RADIO,
                    keywords: "broadcast sync pane multi 广播 批量 群发 多窗口 把输入的命令同时发送到多个窗口",
                    shortcut: Some(ShortcutAction::ToggleBroadcast),
                    action: PaletteAction::ToggleBroadcast,
                },
                ActionDef {
                    title: "侧边栏",
                    detail: "收起或展开左边的列表",
                    icon: Icons::SIDEBAR,
                    keywords: "sidebar hosts ssh windows 主机侧边栏 窗口 显示 隐藏",
                    shortcut: Some(ShortcutAction::ToggleSshSidebar),
                    action: PaletteAction::ToggleSshSidebar,
                },
                ActionDef {
                    title: "SFTP 面板",
                    detail: "浏览远程文件与端口转发",
                    icon: Icons::FOLDER,
                    keywords: "sftp files tunnel 浏览远程文件 端口转发",
                    shortcut: Some(ShortcutAction::ToggleSftpDrawer),
                    action: PaletteAction::ToggleSftpDrawer,
                },
                ActionDef {
                    title: "SSH 常驻隧道",
                    detail: "后台持续保持 -L / -R / -D SOCKS5 隧道不断开，断线自动重连",
                    icon: Icons::LINK,
                    keywords: "ssh tunnel forward socks5 keepalive 常驻 隧道 端口转发 保持连接 不断开 代理",
                    shortcut: None,
                    action: PaletteAction::OpenTunnels,
                },
                ActionDef {
                    title: "检查更新",
                    detail: "检测 Tact 新版本并下载升级",
                    icon: Icons::DOWNLOAD,
                    keywords: "update upgrade check version latest 检查更新 升级 新版本 下载",
                    shortcut: None,
                    action: PaletteAction::CheckUpdates,
                },
                ActionDef {
                    title: "经典模式",
                    detail: "在块状输出与传统终端间切换",
                    icon: Icons::LAYERS,
                    keywords: "classic block warp mode 在块状输出 传统终端间切换",
                    shortcut: Some(ShortcutAction::ToggleClassicMode),
                    action: PaletteAction::ToggleClassicMode,
                },
                ActionDef {
                    title: "Vim 模式",
                    detail: "在输入框切换 Vim 键位",
                    icon: Icons::TERMINAL,
                    keywords: "vim editor modal 在输入框切换 键位",
                    shortcut: Some(ShortcutAction::ToggleVimMode),
                    action: PaletteAction::ToggleVimMode,
                },
                ActionDef {
                    title: "系统监控",
                    detail: "查看远端 CPU、内存、磁盘与进程",
                    icon: Icons::ACTIVITY,
                    keywords: "monitor telemetry cpu htop gpu 查看远端 CPU 内存 磁盘 进程",
                    shortcut: None,
                    action: PaletteAction::ToggleMonitorPopover,
                },
                ActionDef {
                    title: "导出成 Markdown",
                    detail: "导出当前窗口的命令与输出",
                    icon: Icons::FILE_TEXT,
                    keywords: "export markdown report md 导出当前窗口的命令 输出",
                    shortcut: None,
                    action: PaletteAction::ExportMarkdown,
                },
                ActionDef {
                    title: "清空输出",
                    detail: "清空当前窗口的命令块",
                    icon: Icons::BROOM,
                    keywords: "clear blocks screen 清空当前窗口的命令块",
                    shortcut: Some(ShortcutAction::ClearBlocks),
                    action: PaletteAction::ClearBlocks,
                },
                ActionDef {
                    title: "运维巡检",
                    detail: "在多台主机并行执行命令并对比输出",
                    icon: Icons::LAYERS,
                    keywords: "fleet batch exec multi host cluster 批量执行 批量巡检 对勾选的主机并行执行命令并对比输出",
                    shortcut: None,
                    action: PaletteAction::OpenFleetRun,
                },
                ActionDef {
                    title: "容器",
                    detail: "查看 Docker / K8s 容器与日志",
                    icon: Icons::BOX,
                    keywords: "docker k8s kubernetes pod container exec 容器 查看 Docker K8s 日志",
                    shortcut: None,
                    action: PaletteAction::OpenContainers,
                },
                ActionDef {
                    title: "主机管理",
                    detail: "管理 SSH / RDP 主机与分组",
                    icon: Icons::SERVER,
                    keywords: "ssh manager hosts bastion SSH RDP 分组 保险库",
                    shortcut: Some(ShortcutAction::OpenSshManager),
                    action: PaletteAction::OpenSshManager,
                },
                ActionDef {
                    title: "命令模板",
                    detail: "搜索并填充常用运维命令",
                    icon: Icons::SNIPPET,
                    keywords: "snippets templates workflow 搜索并填充常用运维命令",
                    shortcut: Some(ShortcutAction::OpenSnippets),
                    action: PaletteAction::OpenSnippets,
                },
                ActionDef {
                    title: "全部工作区",
                    detail: "预览并切换全部工作区",
                    icon: Icons::SPACES_GRID,
                    keywords: "spaces overview workspace 预览并切换全部工作区",
                    shortcut: Some(ShortcutAction::ToggleSpacesOverview),
                    action: PaletteAction::OpenSpacesOverview,
                },
                ActionDef {
                    title: "设置：外观与主题",
                    detail: "配色方案、字体与字号",
                    icon: Icons::PALETTE,
                    keywords: "settings appearance theme font 配色方案 字体 字号",
                    shortcut: Some(ShortcutAction::OpenSettings),
                    action: PaletteAction::OpenSettings(SettingsCategory::Appearance),
                },
                ActionDef {
                    title: "设置：窗口与首页",
                    detail: "打开的窗口排在哪里，新窗口显示什么",
                    icon: Icons::WINDOW,
                    keywords: "settings window tabs start page new tab 打开的窗口 顶部标签栏 新窗口 新标签页 首页 显示内容",
                    shortcut: None,
                    action: PaletteAction::OpenSettings(SettingsCategory::Windows),
                },
                ActionDef {
                    title: "设置：密钥与 Agent",
                    detail: "管理本地密钥、公钥部署与 SSH Agent",
                    icon: Icons::KEY,
                    keywords: "settings keys agent ssh-add 管理本地密钥 公钥部署 SSH",
                    shortcut: None,
                    action: PaletteAction::OpenSettings(SettingsCategory::Keys),
                },
                ActionDef {
                    title: "设置：SSH 与保险库",
                    detail: "主密码、默认连接与安全护栏",
                    icon: Icons::LOCK,
                    keywords: "settings ssh vault password 主密码 默认连接 安全护栏",
                    shortcut: None,
                    action: PaletteAction::OpenSettings(SettingsCategory::SshSftp),
                },
                ActionDef {
                    title: "设置：监控",
                    detail: "缩略图的位置、显示内容和详情",
                    icon: Icons::ACTIVITY,
                    keywords: "settings monitor cpu memory 缩略图 位置 显示内容 顺序",
                    shortcut: None,
                    action: PaletteAction::OpenSettings(SettingsCategory::Monitor),
                },
                ActionDef {
                    title: "设置：终端与编辑器",
                    detail: "Shell、光标、补全与通知",
                    icon: Icons::TERMINAL,
                    keywords: "settings terminal shell cursor vim 光标 补全 通知 经典模式",
                    shortcut: None,
                    action: PaletteAction::OpenSettings(SettingsCategory::Terminal),
                },
                ActionDef {
                    title: "设置：MCP 服务",
                    detail: "端口、鉴权令牌与接入策略",
                    icon: Icons::PLUG,
                    keywords: "settings mcp ai claude cursor 端口 鉴权令牌 接入策略",
                    shortcut: None,
                    action: PaletteAction::OpenSettings(SettingsCategory::Mcp),
                },
                ActionDef {
                    title: "设置：快捷键",
                    detail: "自定义所有全局与终端键位",
                    icon: Icons::KEYBOARD,
                    keywords: "settings shortcuts keymap 自定义所有全局 终端键位",
                    shortcut: None,
                    action: PaletteAction::OpenSettings(SettingsCategory::Shortcuts),
                },
                ActionDef {
                    title: "设置：审计日志",
                    detail: "查看归档的生产命令记录",
                    icon: Icons::SHIELD,
                    keywords: "settings audit log prod history 审计 查看归档的生产命令记录",
                    shortcut: None,
                    action: PaletteAction::OpenSettings(SettingsCategory::Audit),
                },
                ActionDef {
                    title: "切换浅色和深色外观",
                    detail: "在预设浅色与深色主题间切换",
                    icon: Icons::MOON,
                    keywords: "toggle light dark theme 始终浅色 始终深色 跟随系统 明亮 亮色 暗色 白天 夜间 在预设浅色 深色主题间切换",
                    shortcut: Some(ShortcutAction::ToggleTheme),
                    action: PaletteAction::ToggleThemeMode,
                },
                ActionDef {
                    title: "欢迎页",
                    detail: "重新查看首次使用介绍",
                    icon: Icons::FLAG,
                    keywords: "welcome onboarding guide intro 欢迎 重新查看首次使用介绍",
                    shortcut: None,
                    action: PaletteAction::OpenWelcome,
                },
            ];
            for def in ACTION_DEFS {
                let blob = format!("{} {}", def.title, def.keywords);
                if let Some(base) = fuzzy_score(&blob, needle) {
                    let shortcut_hint = def
                        .shortcut
                        .and_then(|a| sc.get(a))
                        .map(|c| c.compact_label());
                    items.push(PaletteItem {
                        kind_label: "操作",
                        icon: def.icon,
                        title: def.title.to_string(),
                        subtitle: def.detail.to_string(),
                        shortcut_hint,
                        accent_dot: None,
                        kind: PaletteItemKind::Action(def.action),
                        score: base + 75,
                    });
                }
            }
        }

        // 5. Themes (instant switch!)
        if matches!(cat, PaletteCategory::All | PaletteCategory::Themes) {
            for spec in self.theme_store.all_themes() {
                let mode_tag = if spec.is_light {
                    "浅色 始终浅色 明亮 亮色 light"
                } else {
                    "深色 始终深色 暗色 夜间 dark"
                };
                let blob = format!("{} {} 主题 theme", spec.name, mode_tag);
                if let Some(base) = fuzzy_score(&blob, needle) {
                    let dot = spec.accent;
                    items.push(PaletteItem {
                        kind_label: if spec.is_light {
                            "浅色主题"
                        } else {
                            "深色主题"
                        },
                        icon: Icons::PALETTE,
                        title: spec.name.clone(),
                        subtitle: match spec.is_light {
                            true => "切换到这款浅色主题".to_string(),
                            false => "切换到这款深色主题".to_string(),
                        },
                        shortcut_hint: None,
                        accent_dot: Some(dot),
                        kind: PaletteItemKind::ApplyTheme(Box::new(spec)),
                        // Keep themes below hosts & direct actions when query is empty
                        score: base
                            + if cat == PaletteCategory::Themes {
                                120
                            } else {
                                20
                            },
                    });
                }
            }
        }

        items.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.title.cmp(&b.title)));
        items.truncate(16);
        items
    }

    /// The open windows, those of the other workspaces too.
    fn windows_found(&self, category: PaletteCategory, needle: &str) -> Vec<PaletteItem> {
        /// There has to be room for the hosts while nothing is being looked for.
        const MOST_UNASKED: usize = 6;
        let is_unasked = category == PaletteCategory::All && needle.is_empty();
        let space = self.active_space_id();
        let mut windows = (0..self.tabs.len()).collect::<Vec<_>>();
        // Those of this workspace come first.
        windows.sort_by_key(|&idx| self.tabs[idx].space_id != space);
        if is_unasked {
            windows.retain(|&idx| idx != self.active_tab);
            windows.truncate(MOST_UNASKED);
        }
        let found = windows.into_iter().enumerate().filter_map(|(i, idx)| {
            let tab = &self.tabs[idx];
            let (name, about) = self.window_in_words(idx);
            let elsewhere = self.spaces.iter().find(|s| s.id == tab.space_id);
            let elsewhere = elsewhere.filter(|s| s.id != space).map(|s| s.name.as_str());
            let blob = format!("{name} {about} {}", elsewhere.unwrap_or_default());
            let base = fuzzy_score(&blob, needle)?;
            Some(PaletteItem {
                kind_label: "窗口",
                icon: match tab.session.is_ssh() {
                    true => Icons::SERVER,
                    false => Icons::TERMINAL,
                },
                title: name,
                subtitle: match elsewhere {
                    Some(space) => format!("{about} · 工作区 {space}"),
                    None => about,
                },
                shortcut_hint: None,
                accent_dot: None,
                kind: PaletteItemKind::GoToWindow(tab.tab_id),
                // Going back to a host comes before connecting to it once more.
                score: base + if is_unasked { 280 } else { 170 } - (i as i32).min(20),
            })
        });
        found.collect()
    }

    /// The host at an address that was typed instead of the name of one.
    fn address_typed(&self, needle: &str) -> Option<PaletteItem> {
        let parsed = term_core::parse_ssh_address(needle)?;
        let is_plain = !needle.starts_with("ssh ") && parsed.user.is_none();
        let profile = self.profile_at(&parsed);
        let address = profile.display_address();
        let is_known = self.is_saved_host(&profile);
        Some(PaletteItem {
            kind_label: "SSH",
            icon: Icons::PLUG,
            title: format!("连接 {address}"),
            subtitle: match is_known {
                true => format!("{} · {}", profile.name, profile.group),
                false => "直接连接，不存进主机列表".to_string(),
            },
            shortcut_hint: None,
            accent_dot: None,
            kind: PaletteItemKind::ConnectHost(Box::new(profile)),
            // A part of an address may be meant for the hosts that have it in theirs.
            score: if is_plain { 620 } else { 1400 },
        })
    }

    pub fn execute_palette_item(&mut self, item: PaletteItem, cx: &mut Context<Self>) {
        self.modal = ActiveModal::None;
        self.ime_marked_text = None;
        match item.kind {
            PaletteItemKind::GoToWindow(tab_id) => {
                let found = self.tabs.iter().find(|tab| tab.tab_id == tab_id);
                if let Some(space_id) = found.map(|tab| tab.space_id) {
                    if space_id != self.active_space_id() {
                        self.select_space(space_id, cx);
                    }
                    self.page = WorkspacePage::Terminal;
                }
                if let Some(idx) = self.tabs.iter().position(|tab| tab.tab_id == tab_id) {
                    self.select_tab(idx, cx);
                }
            }
            PaletteItemKind::ConnectHost(profile) => {
                self.start_ssh_connect(*profile, None, cx);
            }
            PaletteItemKind::SwitchSpace(space_id) => {
                self.select_space(space_id, cx);
            }
            PaletteItemKind::NewSpace => {
                self.open_new_space_modal(cx);
            }
            PaletteItemKind::RunSnippet(cmd) => {
                self.page = WorkspacePage::Terminal;
                self.put_into_input(cmd, cx);
                self.update_autosuggestion_and_completions(cx);
            }
            PaletteItemKind::ApplyTheme(spec) => {
                self.apply_theme_spec(&spec, cx);
            }
            PaletteItemKind::Action(act) => match act {
                PaletteAction::NewWindow => {
                    let shared = self.shared.clone();
                    cx.defer(move |cx| crate::open_workspace_window(shared, cx));
                }
                PaletteAction::NewTab => {
                    self.page = WorkspacePage::Terminal;
                    self.open_local_tab(cx);
                }
                PaletteAction::PrevTab => {
                    self.switch_tab_relative(-1, cx);
                }
                PaletteAction::NextTab => {
                    self.switch_tab_relative(1, cx);
                }
                PaletteAction::SplitHorizontal => {
                    self.page = WorkspacePage::Terminal;
                    self.split_active_tab(SplitLayout::Horizontal, cx);
                }
                PaletteAction::SplitVertical => {
                    self.page = WorkspacePage::Terminal;
                    self.split_active_tab(SplitLayout::Vertical, cx);
                }
                PaletteAction::ToggleBroadcast => {
                    self.page = WorkspacePage::Terminal;
                    self.toggle_send_group(cx);
                }
                PaletteAction::ToggleSshSidebar => {
                    self.page = WorkspacePage::Terminal;
                    self.toggle_side_panel(SidePanel::Left, cx);
                }
                PaletteAction::ToggleSftpDrawer => {
                    self.page = WorkspacePage::Terminal;
                    self.toggle_side_panel(SidePanel::Sftp, cx);
                }
                PaletteAction::ToggleClassicMode => {
                    self.page = WorkspacePage::Terminal;
                    if let Some(t) = self.active_tab() {
                        let is_classic =
                            t.session.viewport_mode() == term_core::ViewportMode::Classic;
                        t.session.set_force_classic(!is_classic);
                    }
                    cx.notify();
                }
                PaletteAction::ToggleVimMode => {
                    self.vim_mode_global = !self.vim_mode_global;
                    for tab in &mut self.tabs {
                        for pane in &mut tab.panes {
                            pane.editor.set_vim_enabled(self.vim_mode_global);
                        }
                    }
                    let v = self.vim_mode_global;
                    self.update_settings(|s| s.vim_mode = v, cx);
                }
                PaletteAction::ToggleMonitorPopover => {
                    self.page = WorkspacePage::Terminal;
                    self.toggle_monitor(cx);
                }
                PaletteAction::ExportMarkdown => {
                    self.export_active_blocks_markdown(cx);
                }
                PaletteAction::OpenSshManager => {
                    self.open_ssh_manager_page(None, cx);
                }
                PaletteAction::OpenTunnels => {
                    self.open_tunnels_page(None, cx);
                }
                PaletteAction::OpenFleetRun => {
                    self.open_fleet_run_page(cx);
                }
                PaletteAction::OpenContainers => {
                    self.open_containers_modal(cx);
                }
                PaletteAction::OpenSnippets => {
                    self.open_snippets_modal(cx);
                }
                PaletteAction::OpenSpacesOverview => {
                    self.toggle_spaces_overview(cx);
                }
                PaletteAction::OpenSettings(cat) => {
                    self.open_settings_tab(Some(cat), cx);
                }
                PaletteAction::CheckUpdates => {
                    self.open_settings_tab(Some(SettingsCategory::Updates), cx);
                    self.check_for_updates(true, cx);
                }
                PaletteAction::OpenWelcome => {
                    self.open_welcome_page(cx);
                }
                PaletteAction::ToggleThemeMode => {
                    self.toggle_theme(cx);
                }
                PaletteAction::ClearBlocks => {
                    if let Some(t) = self.active_tab() {
                        t.session.clear_blocks();
                    }
                    cx.notify();
                }
            },
        }
    }

    pub fn render_command_palette_modal(
        &self,
        qc: &QuickConnectState,
        cx: &mut Context<Self>,
    ) -> Div {
        // The line to type in, the categories, and what the keys do.
        const CHROME_H: f32 = 118.0;
        let theme = self.theme;
        let (category, _) = parse_palette_query(&qc.query, qc.category);
        let is_mixed = category == PaletteCategory::All;
        let items = self.build_palette_items(qc);
        let is_empty = items.is_empty();
        let selected = qc.selected.min(items.len().saturating_sub(1));

        let categories = PaletteCategory::ALL
            .into_iter()
            .enumerate()
            .map(|(i, cat)| {
                let label = match cat.prefix() {
                    Some(prefix) => format!("{} {prefix}", cat.label()),
                    None => cat.label().to_string(),
                };
                div()
                    .id(("pal-cat", i))
                    .px_2()
                    .py(px(3.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .text_size(px(11.0))
                    .map(|el| match category == cat {
                        true => el
                            .bg(theme.active_tab_bg)
                            .shadow(theme.card_shadow())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.text_command),
                        false => el
                            .text_color(theme.text_muted)
                            .hover(move |s| s.bg(theme.hover_bg)),
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            if let ActiveModal::QuickConnect(st) = &mut this.modal {
                                st.category = cat;
                                st.selected = 0;
                            }
                            this.palette_scroll_handle
                                .set_offset(gpui::point(px(0.0), px(0.0)));
                            cx.notify();
                        }),
                    )
                    .child(label)
            });
        let categories = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap_1()
            .h(px(37.0))
            .px_3()
            .bg(theme.sidebar_bg)
            .border_b_1()
            .border_color(theme.border_subtle)
            .children(categories);
        let rows = items.into_iter().enumerate().map(|(i, item)| {
            let is_chosen = i == selected;
            let mark = match item.accent_dot {
                Some(color) => ui::dot(8.0, gpui::rgb(color)).into_any_element(),
                None => icon(
                    item.icon,
                    px(13.5),
                    match is_chosen {
                        true => theme.accent_blue,
                        false => theme.text_muted,
                    },
                )
                .into_any_element(),
            };
            let keys = item.shortcut_hint.clone().map(|keys| {
                div()
                    .px(px(6.0))
                    .rounded(px(4.0))
                    .bg(theme.app_bg)
                    .border_1()
                    .border_color(theme.border_subtle)
                    .text_size(px(11.0))
                    .text_color(theme.text_secondary)
                    .child(keys)
            });
            let (title, subtitle) = (item.title.clone(), item.subtitle.clone());
            let kind = is_mixed.then_some(item.kind_label);
            div()
                .id(("pal-item", i))
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(10.0))
                .px(px(10.0))
                .py(px(6.0))
                .rounded(ui::CONTROL_RADIUS)
                .cursor_pointer()
                .map(|el| match is_chosen {
                    true => el.bg(theme.popup_selected_bg),
                    false => el.hover(move |s| s.bg(theme.hover_bg)),
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        this.execute_palette_item(item.clone(), cx);
                    }),
                )
                .child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .justify_center()
                        .w(px(14.0))
                        .child(mark),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .truncate()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.text_command)
                                .child(title),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(11.0))
                                .text_color(theme.text_muted)
                                .child(subtitle),
                        ),
                )
                .children(keys)
                .children(kind.map(|kind| {
                    div()
                        .flex_shrink_0()
                        .text_size(px(11.0))
                        .text_color(theme.text_muted)
                        .child(kind)
                }))
        });
        let rows = rows.collect::<Vec<_>>();

        ui::flush_sheet(theme, 560.0)
            .child(
                ui::search_line(theme)
                    .child(self.render_field(
                        Field::PaletteQuery,
                        &qc.query,
                        "找窗口、主机、命令，或者输入 用户@地址 直接连接",
                        16.0,
                        cx,
                    ))
                    .child(
                        ui::tag("Esc", theme.surface_elevated, theme.text_muted)
                            .px(px(6.0))
                            .rounded(px(4.0)),
                    ),
            )
            .child(categories)
            .child(
                div()
                    .id("palette-results-list")
                    .flex()
                    .flex_col()
                    // Fixed, not max: the sheet is centered, so a shrinking list would move the
                    // line to type in.
                    .h(self.modal_max_h(364.0 + CHROME_H) - px(CHROME_H))
                    .overflow_y_scroll()
                    .track_scroll(&self.palette_scroll_handle)
                    .on_scroll(|_, _, cx| cx.stop_propagation())
                    .p_1p5()
                    .when(is_empty, |el| {
                        el.justify_center()
                            .child(ui::empty_state(theme, "没有匹配项", ""))
                    })
                    .children(rows),
            )
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .justify_between()
                    .h(px(35.0))
                    .px_4()
                    .rounded_b(ui::POPOVER_INNER_RADIUS)
                    .bg(theme.sidebar_bg)
                    .border_t_1()
                    .border_color(theme.border_subtle)
                    .text_size(px(11.0))
                    .text_color(theme.text_muted)
                    .child("↑↓ 选择 · Enter 执行 · Tab 分类")
                    .child("@主机  #工作区  $模板  >操作  ~主题"),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_palette_prefixes_and_scores_fuzzy_matches() {
        assert_eq!(
            parse_palette_query("@prod-web", PaletteCategory::All),
            (PaletteCategory::Hosts, "prod-web")
        );
        assert_eq!(
            parse_palette_query("  >分屏", PaletteCategory::All),
            (PaletteCategory::Actions, "分屏")
        );
        assert_eq!(
            parse_palette_query("~tokyo", PaletteCategory::Hosts),
            (PaletteCategory::Themes, "tokyo")
        );
        assert_eq!(
            parse_palette_query("gpu", PaletteCategory::Spaces),
            (PaletteCategory::Spaces, "gpu")
        );

        let exact = fuzzy_score("prod-gpu-01", "prod-gpu-01").unwrap();
        let prefix = fuzzy_score("prod-gpu-01", "prod").unwrap();
        let subseq = fuzzy_score("prod-gpu-01", "pg01").unwrap();
        assert!(exact > prefix);
        assert!(prefix > subseq);
        assert!(fuzzy_score("prod-gpu-01", "zzz").is_none());
    }
}
