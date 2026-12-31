use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::ScrollHandle;
use term_completer::HistoryEntry;
use term_core::CommandAssessment;
use term_editor::InputEditor;
use term_mcp::McpApprovalRequest;
use term_ssh::{
    BastionMode, ForwardKind, HostProtocol, PortForwardRule, RdpSettings, SshAuthMethod,
    SshHostProfile, SshKeyAlgorithm, VaultStatus, format_octal_mode,
};
use tokio::sync::oneshot;
use uuid::Uuid;

use crate::host_list::DEFAULT_GROUP;
use crate::host_picks::{Picks, how_many};
use crate::icons::Icons;
use crate::login_ui::LoginQuestionState;

/// Top-level workspace view: normal terminal tabs, dedicated SSH Host Manager page,
/// or dedicated Settings page. Switching pages never interrupts active terminal sessions!
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum WorkspacePage {
    #[default]
    Terminal,
    Welcome,
    SpacesOverview,
    SshManager,
    Tunnels,
    FleetRun,
    Settings,
}

/// Non-terminal utility pages that live as native closable tabs (`⌘W` / `×`) in the top tab bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PageTabKind {
    Settings,
    SshManager,
    Tunnels,
    FleetRun,
}

impl PageTabKind {
    pub fn title(self) -> &'static str {
        match self {
            Self::Settings => "偏好设置",
            Self::SshManager => "主机管理",
            Self::Tunnels => "SSH 隧道",
            Self::FleetRun => "运维巡检",
        }
    }

    pub fn workspace_page(self) -> WorkspacePage {
        match self {
            Self::Settings => WorkspacePage::Settings,
            Self::SshManager => WorkspacePage::SshManager,
            Self::Tunnels => WorkspacePage::Tunnels,
            Self::FleetRun => WorkspacePage::FleetRun,
        }
    }

    pub fn from_workspace_page(page: WorkspacePage) -> Option<Self> {
        match page {
            WorkspacePage::Settings => Some(Self::Settings),
            WorkspacePage::SshManager => Some(Self::SshManager),
            WorkspacePage::Tunnels => Some(Self::Tunnels),
            WorkspacePage::FleetRun => Some(Self::FleetRun),
            WorkspacePage::Terminal | WorkspacePage::Welcome | WorkspacePage::SpacesOverview => {
                None
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageTab {
    pub space_id: Uuid,
    pub kind: PageTabKind,
}

/// Unified slot inside the active Space's top tab strip (Terminal tabs + open Page tabs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabSlot {
    Terminal(usize),
    Page(PageTabKind),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SettingsCategory {
    #[default]
    Appearance,
    Windows,
    Terminal,
    SshSftp,
    Monitor,
    Keys,
    Mcp,
    Shortcuts,
    Audit,
    Updates,
}

impl SettingsCategory {
    pub const ALL: [SettingsCategory; 10] = [
        SettingsCategory::Appearance,
        SettingsCategory::Windows,
        SettingsCategory::Terminal,
        SettingsCategory::SshSftp,
        SettingsCategory::Monitor,
        SettingsCategory::Keys,
        SettingsCategory::Mcp,
        SettingsCategory::Shortcuts,
        SettingsCategory::Audit,
        SettingsCategory::Updates,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SettingsCategory::Appearance => "外观与主题",
            SettingsCategory::Windows => "窗口与首页",
            SettingsCategory::Terminal => "终端与编辑器",
            SettingsCategory::SshSftp => "SSH 与保险库",
            SettingsCategory::Monitor => "监控",
            SettingsCategory::Keys => "密钥与 Agent",
            SettingsCategory::Mcp => "MCP 服务",
            SettingsCategory::Shortcuts => "快捷键",
            SettingsCategory::Audit => "审计日志",
            SettingsCategory::Updates => "关于与更新",
        }
    }

    pub fn icon(self) -> &'static [u8] {
        match self {
            SettingsCategory::Appearance => Icons::PALETTE,
            SettingsCategory::Windows => Icons::WINDOW,
            SettingsCategory::Terminal => Icons::TERMINAL,
            SettingsCategory::SshSftp => Icons::SERVER,
            SettingsCategory::Monitor => Icons::ACTIVITY,
            SettingsCategory::Keys => Icons::KEY,
            SettingsCategory::Mcp => Icons::PLUG,
            SettingsCategory::Shortcuts => Icons::KEYBOARD,
            SettingsCategory::Audit => Icons::SHIELD,
            SettingsCategory::Updates => Icons::DOWNLOAD,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SshListFilter {
    #[default]
    All,
    Favorites,
    SshConfig,
}

impl SshListFilter {
    pub const ALL: [SshListFilter; 3] = [
        SshListFilter::All,
        SshListFilter::Favorites,
        SshListFilter::SshConfig,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SshListFilter::All => "全部",
            SshListFilter::Favorites => "收藏",
            SshListFilter::SshConfig => "ssh config",
        }
    }
}

/// View mode on the full Host Manager page (`WorkspacePage::SshManager`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum HostViewMode {
    #[default]
    Cards,
    Table,
}

/// Left-sidebar navigation scope on the Host Manager page.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum HostScope {
    #[default]
    All,
    Online,
    Favorites,
    Recent,
    SshConfig,
    Group(String),
}

/// Protocol filter pills in the Host Manager toolbar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum HostProtoFilter {
    #[default]
    All,
    Ssh,
    Bastion,
    Rdp,
}

impl HostProtoFilter {
    pub const ALL: [HostProtoFilter; 4] = [
        HostProtoFilter::All,
        HostProtoFilter::Ssh,
        HostProtoFilter::Bastion,
        HostProtoFilter::Rdp,
    ];

    pub fn label(self) -> &'static str {
        match self {
            HostProtoFilter::All => "全部",
            HostProtoFilter::Ssh => "SSH",
            HostProtoFilter::Bastion => "堡垒机",
            HostProtoFilter::Rdp => "RDP",
        }
    }

    pub fn matches(self, host: &SshHostProfile) -> bool {
        match self {
            HostProtoFilter::All => true,
            HostProtoFilter::Ssh => {
                host.protocol == HostProtocol::Ssh && host.bastion_mode == BastionMode::Direct
            }
            HostProtoFilter::Bastion => {
                host.protocol == HostProtocol::Ssh && host.bastion_mode != BastionMode::Direct
            }
            HostProtoFilter::Rdp => host.protocol == HostProtocol::Rdp,
        }
    }
}

/// Sorting mode for the Host Manager workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum HostSort {
    #[default]
    Recent,
    Name,
    Ip,
}

impl HostSort {
    pub const ALL: [HostSort; 3] = [HostSort::Recent, HostSort::Name, HostSort::Ip];

    pub fn label(self) -> &'static str {
        match self {
            HostSort::Recent => "常用优先",
            HostSort::Name => "名称",
            HostSort::Ip => "IP",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostFormField {
    Name,
    Host,
    Port,
    User,
    IdentityFile,
    ProxyJump,
    Password,
    JumpServerUser,
    JumpServerSystemUser,
    TargetAsset,
    TotpSecret,
    KeepaliveSecs,
    Notes,
    PfName,
    PfBindPort,
    PfTargetHost,
    PfTargetPort,
    RdpDomain,
    RdpShareFolder,
    RdpGateway,
    RdpLoadBalance,
}

impl HostFormField {
    pub fn placeholder(self) -> &'static str {
        match self {
            HostFormField::Name => "主机名称",
            HostFormField::Host => "IP 或域名",
            HostFormField::Port => "22",
            HostFormField::User => "root",
            HostFormField::IdentityFile => "~/.ssh/id_ed25519",
            HostFormField::ProxyJump => "已保存的主机名，或者 用户@地址:端口",
            HostFormField::Password => "留空就用已保存的密码",
            HostFormField::JumpServerUser => "",
            HostFormField::JumpServerSystemUser => "root",
            HostFormField::TargetAsset => "IP，留空进菜单",
            HostFormField::TotpSecret => "Base32 密钥",
            HostFormField::KeepaliveSecs => "20",
            HostFormField::Notes => "",
            HostFormField::PfName => "规则名称",
            HostFormField::PfBindPort => "端口",
            HostFormField::PfTargetHost => "127.0.0.1",
            HostFormField::PfTargetPort => "端口",
            HostFormField::RdpDomain => "选填",
            HostFormField::RdpShareFolder => "选填，本机的文件夹",
            HostFormField::RdpGateway => "选填",
            HostFormField::RdpLoadBalance => "选填",
        }
    }
}

/// What the host page shows of the chosen host.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum HostPane {
    /// None is chosen.
    #[default]
    Closed,
    /// What it is, and what can be done with it.
    Info,
    /// The form for it, or for a new one.
    Form,
}

/// The parts of the form that are folded until they are wanted. One is open at a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormPart {
    Way,
    Forwards,
    Totp,
    Notes,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HostFormState {
    pub editing_id: Option<String>,
    pub protocol: HostProtocol,
    pub name: String,
    pub host: String,
    pub port: String,
    pub user: String,
    pub group: String,
    pub auth: SshAuthMethod,
    pub bastion_mode: BastionMode,
    pub rdp_domain: String,
    pub rdp_width: u16,
    pub rdp_height: u16,
    pub rdp_fullscreen: bool,
    pub rdp_dynamic_res: bool,
    pub rdp_clipboard: bool,
    pub rdp_admin: bool,
    pub rdp_share_folder: String,
    pub rdp_gateway: String,
    pub rdp_load_balance: String,
    pub identity_file: String,
    pub forward_agent: bool,
    pub proxy_jump: String,
    pub jumpserver_user: String,
    pub jumpserver_system_user: String,
    pub target_asset: String,
    pub totp_secret: String,
    pub has_saved_totp: bool,
    pub keepalive_secs: String,
    pub notes: String,
    pub password: String,
    pub show_password: bool,
    pub auto_warpify: bool,
    pub favorite: bool,
    pub port_forwards: Vec<PortForwardRule>,
    pub pf_kind: ForwardKind,
    pub pf_name: String,
    pub pf_bind_port: String,
    pub pf_target_host: String,
    pub pf_target_port: String,
    pub focused: HostFormField,
}

impl HostFormState {
    /// Whether something would get lost if this went back to being `opened`.
    pub fn has_changed_since(&self, opened: &Self) -> bool {
        let untouched = Self {
            focused: self.focused,
            show_password: self.show_password,
            ..opened.clone()
        };
        *self != untouched
    }

    pub fn new_empty(default_auto_warpify: bool) -> Self {
        Self {
            editing_id: None,
            protocol: HostProtocol::Ssh,
            name: String::new(),
            host: String::new(),
            port: "22".into(),
            user: std::env::var("USER").unwrap_or_else(|_| "root".into()),
            group: "默认分组".into(),
            auth: SshAuthMethod::Auto,
            bastion_mode: BastionMode::Direct,
            rdp_domain: String::new(),
            rdp_width: 1920,
            rdp_height: 1080,
            rdp_fullscreen: false,
            rdp_dynamic_res: true,
            rdp_clipboard: true,
            rdp_admin: false,
            rdp_share_folder: String::new(),
            rdp_gateway: String::new(),
            rdp_load_balance: String::new(),
            identity_file: String::new(),
            forward_agent: false,
            proxy_jump: String::new(),
            jumpserver_user: String::new(),
            jumpserver_system_user: "root".into(),
            target_asset: String::new(),
            totp_secret: String::new(),
            has_saved_totp: false,
            keepalive_secs: "15".into(),
            notes: String::new(),
            password: String::new(),
            show_password: false,
            auto_warpify: default_auto_warpify,
            favorite: false,
            port_forwards: Vec::new(),
            pf_kind: ForwardKind::Local,
            pf_name: String::new(),
            pf_bind_port: "13306".into(),
            pf_target_host: "127.0.0.1".into(),
            pf_target_port: "3306".into(),
            focused: HostFormField::Name,
        }
    }

    pub fn from_profile(p: &SshHostProfile) -> Self {
        Self {
            editing_id: Some(p.id.clone()),
            protocol: p.protocol,
            name: p.name.clone(),
            host: p.host.clone(),
            port: p.port.to_string(),
            user: p.user.clone(),
            // Saving an imported host turns it into a stored one, which needs a real group.
            group: if p.group == term_ssh::SSH_CONFIG_GROUP {
                "默认分组".into()
            } else {
                p.group.clone()
            },
            auth: p.auth.clone(),
            bastion_mode: p.bastion_mode,
            rdp_domain: p.rdp.domain.clone(),
            rdp_width: p.rdp.width,
            rdp_height: p.rdp.height,
            rdp_fullscreen: p.rdp.fullscreen,
            rdp_dynamic_res: p.rdp.dynamic_resolution,
            rdp_clipboard: p.rdp.clipboard,
            rdp_admin: p.rdp.admin_session,
            rdp_share_folder: p.rdp.share_folder.clone().unwrap_or_default(),
            rdp_gateway: p.rdp.gateway_hostname.clone().unwrap_or_default(),
            rdp_load_balance: p.rdp.load_balance_info.clone().unwrap_or_default(),
            identity_file: p.identity_file.clone().unwrap_or_default(),
            forward_agent: p.forward_agent,
            proxy_jump: p.proxy_jump.clone().unwrap_or_default(),
            jumpserver_user: match &p.jumpserver_user {
                Some(user) => user.clone(),
                None if p.is_jumpserver() => p.user.clone(),
                None => String::new(),
            },
            jumpserver_system_user: p
                .jumpserver_system_user
                .clone()
                .unwrap_or_else(|| "root".into()),
            target_asset: p.target_asset.clone().unwrap_or_default(),
            totp_secret: String::new(),
            has_saved_totp: p.has_totp,
            keepalive_secs: p.keepalive_secs.to_string(),
            notes: p.notes.clone(),
            password: String::new(),
            show_password: false,
            auto_warpify: p.auto_warpify,
            favorite: p.favorite,
            port_forwards: p.port_forwards.clone(),
            pf_kind: ForwardKind::Local,
            pf_name: String::new(),
            pf_bind_port: "13306".into(),
            pf_target_host: "127.0.0.1".into(),
            pf_target_port: "3306".into(),
            focused: HostFormField::Name,
        }
    }

    pub fn active_field_mut(&mut self) -> &mut String {
        match self.focused {
            HostFormField::Name => &mut self.name,
            HostFormField::Host => &mut self.host,
            HostFormField::Port => &mut self.port,
            HostFormField::User => &mut self.user,
            HostFormField::IdentityFile => &mut self.identity_file,
            HostFormField::ProxyJump => &mut self.proxy_jump,
            HostFormField::Password => &mut self.password,
            HostFormField::JumpServerUser => &mut self.jumpserver_user,
            HostFormField::JumpServerSystemUser => &mut self.jumpserver_system_user,
            HostFormField::TargetAsset => &mut self.target_asset,
            HostFormField::TotpSecret => &mut self.totp_secret,
            HostFormField::KeepaliveSecs => &mut self.keepalive_secs,
            HostFormField::Notes => &mut self.notes,
            HostFormField::PfName => &mut self.pf_name,
            HostFormField::PfBindPort => &mut self.pf_bind_port,
            HostFormField::PfTargetHost => &mut self.pf_target_host,
            HostFormField::PfTargetPort => &mut self.pf_target_port,
            HostFormField::RdpDomain => &mut self.rdp_domain,
            HostFormField::RdpShareFolder => &mut self.rdp_share_folder,
            HostFormField::RdpGateway => &mut self.rdp_gateway,
            HostFormField::RdpLoadBalance => &mut self.rdp_load_balance,
        }
    }

    pub fn field_value(&self, field: HostFormField) -> &str {
        match field {
            HostFormField::Name => &self.name,
            HostFormField::Host => &self.host,
            HostFormField::Port => &self.port,
            HostFormField::User => &self.user,
            HostFormField::IdentityFile => &self.identity_file,
            HostFormField::ProxyJump => &self.proxy_jump,
            HostFormField::Password => &self.password,
            HostFormField::JumpServerUser => &self.jumpserver_user,
            HostFormField::JumpServerSystemUser => &self.jumpserver_system_user,
            HostFormField::TargetAsset => &self.target_asset,
            HostFormField::TotpSecret => &self.totp_secret,
            HostFormField::KeepaliveSecs => &self.keepalive_secs,
            HostFormField::Notes => &self.notes,
            HostFormField::PfName => &self.pf_name,
            HostFormField::PfBindPort => &self.pf_bind_port,
            HostFormField::PfTargetHost => &self.pf_target_host,
            HostFormField::PfTargetPort => &self.pf_target_port,
            HostFormField::RdpDomain => &self.rdp_domain,
            HostFormField::RdpShareFolder => &self.rdp_share_folder,
            HostFormField::RdpGateway => &self.rdp_gateway,
            HostFormField::RdpLoadBalance => &self.rdp_load_balance,
        }
    }

    pub fn is_jumpserver(&self) -> bool {
        self.protocol == HostProtocol::Ssh && self.bastion_mode == BastionMode::JumpServerDirect
    }

    /// The inputs that are on the page, in the order in which Tab goes through them.
    pub fn visible_fields(&self, open: Option<FormPart>) -> Vec<HostFormField> {
        use HostFormField::*;
        let mut fields = vec![Name, Host, Port];
        if !self.is_jumpserver() {
            fields.push(User);
        }
        if self.protocol == HostProtocol::Rdp {
            fields.extend([
                Password,
                RdpDomain,
                RdpShareFolder,
                RdpGateway,
                RdpLoadBalance,
                ProxyJump,
                Notes,
            ]);
            return fields;
        }
        if self.asks_for_key() {
            fields.push(IdentityFile);
        }
        if self.asks_for_password() {
            fields.push(Password);
        }
        match open {
            Some(FormPart::Way) => match self.bastion_mode {
                BastionMode::Direct => {}
                BastionMode::ProxyJumpChain => fields.push(ProxyJump),
                BastionMode::JumpServerDirect => {
                    fields.extend([JumpServerUser, JumpServerSystemUser, TargetAsset]);
                }
            },
            Some(FormPart::Forwards) => {
                fields.extend([PfName, PfBindPort]);
                if self.pf_kind != ForwardKind::DynamicSocks5 {
                    fields.extend([PfTargetHost, PfTargetPort]);
                }
            }
            Some(FormPart::Totp) => fields.push(TotpSecret),
            Some(FormPart::Notes) => fields.push(Notes),
            None => {}
        }
        fields.push(KeepaliveSecs);
        fields
    }

    pub fn asks_for_key(&self) -> bool {
        match self.auth {
            SshAuthMethod::PrivateKey => true,
            // It is used if there is one.
            SshAuthMethod::Auto => !self.identity_file.trim().is_empty(),
            _ => false,
        }
    }

    pub fn asks_for_password(&self) -> bool {
        matches!(self.auth, SshAuthMethod::Password | SshAuthMethod::Auto)
    }

    /// Go on to the next or the previous input.
    pub fn move_focus(&mut self, back: bool, open: Option<FormPart>) {
        let fields = self.visible_fields(open);
        let at = fields.iter().position(|&field| field == self.focused);
        let next = match (at, back) {
            (None, _) => 0,
            (Some(i), false) => (i + 1) % fields.len(),
            (Some(i), true) => (i + fields.len() - 1) % fields.len(),
        };
        self.focused = fields[next];
    }

    pub fn add_draft_port_forward(&mut self) -> Result<(), String> {
        let bind_port = self
            .pf_bind_port
            .trim()
            .parse::<u16>()
            .map_err(|_| "端口要在 1 到 65535 之间".to_string())?;
        let target_port = if self.pf_kind == ForwardKind::DynamicSocks5 {
            0
        } else {
            self.pf_target_port
                .trim()
                .parse::<u16>()
                .map_err(|_| "目标端口要在 1 到 65535 之间".to_string())?
        };
        let target_host = if self.pf_target_host.trim().is_empty() {
            "127.0.0.1".to_string()
        } else {
            self.pf_target_host.trim().to_string()
        };
        let name = if self.pf_name.trim().is_empty() {
            format!("{} :{}", self.pf_kind.flag(), bind_port)
        } else {
            self.pf_name.trim().to_string()
        };
        self.port_forwards.push(PortForwardRule {
            id: uuid::Uuid::new_v4().to_string(),
            name,
            kind: self.pf_kind,
            bind_host: "127.0.0.1".into(),
            bind_port,
            target_host,
            target_port,
            auto_start: false,
            keep_alive: false,
        });
        self.pf_name.clear();
        Ok(())
    }

    /// Returns `(profile, optional_password, optional_totp_secret)`.
    pub fn to_profile(&self) -> Result<(SshHostProfile, Option<String>, Option<String>), String> {
        let host = self.host.trim();
        if host.is_empty() {
            return Err("请填写地址".into());
        }
        let user = match self.is_jumpserver() {
            true => self.jumpserver_user.trim(),
            false => self.user.trim(),
        };
        let has_asset = !self.target_asset.trim().is_empty();
        match self.is_jumpserver() {
            true if user.is_empty() => return Err("请填写 JumpServer 登录账号".into()),
            true if has_asset && self.jumpserver_system_user.trim().is_empty() => {
                return Err("请填写资产系统用户".into());
            }
            false if user.is_empty() => return Err("请填写用户名".into()),
            _ => {}
        }
        let port = self
            .port
            .trim()
            .parse::<u16>()
            .map_err(|_| "端口要在 1 到 65535 之间".to_string())?;
        let keepalive_secs = self.keepalive_secs.trim().parse::<u16>().unwrap_or(15);
        let name = if self.name.trim().is_empty() {
            if !self.target_asset.trim().is_empty() {
                format!("{}@{}", host, self.target_asset.trim())
            } else {
                host.to_string()
            }
        } else {
            self.name.trim().to_string()
        };

        let mut profile = SshHostProfile::new(name, host, user);
        if let Some(id) = &self.editing_id
            && !id.starts_with("ssh-config:")
        {
            profile.id = id.clone();
        }
        profile.protocol = self.protocol;
        profile.port = port;
        profile.group = self.group.trim().to_string();
        profile.auth = self.auth.clone();
        profile.bastion_mode = self.bastion_mode;
        profile.rdp = RdpSettings {
            domain: self.rdp_domain.trim().to_string(),
            width: self.rdp_width,
            height: self.rdp_height,
            fullscreen: self.rdp_fullscreen,
            dynamic_resolution: self.rdp_dynamic_res,
            clipboard: self.rdp_clipboard,
            admin_session: self.rdp_admin,
            share_folder: (!self.rdp_share_folder.trim().is_empty())
                .then(|| self.rdp_share_folder.trim().to_string()),
            load_balance_info: (!self.rdp_load_balance.trim().is_empty())
                .then(|| self.rdp_load_balance.trim().to_string()),
            gateway_hostname: (!self.rdp_gateway.trim().is_empty())
                .then(|| self.rdp_gateway.trim().to_string()),
        };
        profile.identity_file =
            (!self.identity_file.trim().is_empty()).then(|| self.identity_file.trim().to_string());
        profile.forward_agent = self.forward_agent;
        profile.proxy_jump =
            (!self.proxy_jump.trim().is_empty()).then(|| self.proxy_jump.trim().to_string());
        profile.jumpserver_user = (!self.jumpserver_user.trim().is_empty())
            .then(|| self.jumpserver_user.trim().to_string());
        profile.jumpserver_system_user = (!self.jumpserver_system_user.trim().is_empty())
            .then(|| self.jumpserver_system_user.trim().to_string());
        profile.target_asset =
            (!self.target_asset.trim().is_empty()).then(|| self.target_asset.trim().to_string());
        profile.has_totp = self.has_saved_totp || !self.totp_secret.trim().is_empty();
        profile.keepalive_secs = keepalive_secs;
        profile.port_forwards = self.port_forwards.clone();
        profile.notes = self.notes.trim().to_string();
        profile.auto_warpify = self.auto_warpify;
        profile.favorite = self.favorite;

        let secret = (!self.password.is_empty()).then(|| self.password.clone());
        let totp =
            (!self.totp_secret.trim().is_empty()).then(|| self.totp_secret.trim().to_string());
        Ok((profile, secret, totp))
    }
}

/// UI state for the dedicated persistent SSH Tunnels page (`WorkspacePage::Tunnels`).
#[derive(Clone, Debug)]
pub struct TunnelCenterState {
    pub creating: bool,
    pub host_id: Option<String>,
    pub kind: ForwardKind,
    pub name: String,
    pub bind_host: String,
    pub bind_port: String,
    pub target_host: String,
    pub target_port: String,
    pub keep_alive_on_boot: bool,
    pub focused: u8,
    pub notice: Option<(String, bool)>,
}

impl Default for TunnelCenterState {
    fn default() -> Self {
        Self {
            creating: false,
            host_id: None,
            kind: ForwardKind::Local,
            name: String::new(),
            bind_host: "127.0.0.1".into(),
            bind_port: String::new(),
            target_host: "127.0.0.1".into(),
            target_port: String::new(),
            keep_alive_on_boot: true,
            focused: 1,
            notice: None,
        }
    }
}

impl TunnelCenterState {
    pub fn active_field_mut(&mut self) -> &mut String {
        match self.focused {
            0 => &mut self.name,
            1 => &mut self.bind_port,
            2 => &mut self.target_host,
            _ => &mut self.target_port,
        }
    }
}

/// The list of hosts, which is one and the same beside the terminal and on the page for hosts, and
/// what that page shows of the chosen one.
#[derive(Clone, Debug)]
pub struct SshManagerState {
    pub search: String,
    pub search_focused: bool,
    pub filter: SshListFilter,
    pub view_mode: HostViewMode,
    pub scope: HostScope,
    pub proto_filter: HostProtoFilter,
    pub sort: HostSort,
    pub group_filter: String,
    pub group_filter_focused: bool,
    pub tools_menu_open: bool,
    /// Cached last-visit unix timestamp per host ID or host name (refreshed on page open/connect,
    /// never queried from SQLite during GPUI render frames).
    pub host_visits: HashMap<String, i64>,
    /// Parent groups collapsed in the left navigation tree of the Host Manager page.
    pub nav_folded_groups: HashSet<String>,
    pub expanded_groups: HashSet<String>,
    pub search_collapsed: Option<(String, HashSet<String>)>,
    pub new_group_open: bool,
    pub new_group_parent: Option<String>,
    pub new_group_name: String,
    pub new_group_is_prod: bool,
    pub new_group_color: String,
    /// Ticked to do something with all of them at once.
    pub picks: Picks,
    pub selected_id: Option<String>,
    /// The one before it, to go back to when a new host is not made after all.
    pub previous_id: Option<String>,
    pub pane: HostPane,
    pub form: HostFormState,
    /// The form before anything was typed into it.
    pub opened_form: HostFormState,
    pub open_part: Option<FormPart>,
    /// The menu with the groups in the form.
    pub group_menu_open: bool,
    pub notice: Option<(String, bool)>,
    pub testing_connection: bool,
    pub message: Option<FormMessage>,
    pub test_gen: u64,
}

/// What came of testing or saving a host.
#[derive(Clone, Debug)]
pub struct FormMessage {
    text: String,
    is_error: bool,
    /// The form that it is about.
    form: HostFormState,
}

impl SshManagerState {
    pub fn new(default_auto_warpify: bool) -> Self {
        Self {
            search: String::new(),
            search_focused: false,
            filter: SshListFilter::All,
            view_mode: HostViewMode::Cards,
            scope: HostScope::All,
            proto_filter: HostProtoFilter::All,
            sort: HostSort::Recent,
            group_filter: String::new(),
            group_filter_focused: false,
            tools_menu_open: false,
            host_visits: HashMap::new(),
            nav_folded_groups: HashSet::new(),
            expanded_groups: HashSet::new(),
            search_collapsed: None,
            new_group_open: false,
            new_group_parent: None,
            new_group_name: String::new(),
            new_group_is_prod: false,
            new_group_color: "#268bd2".into(),
            picks: Picks::default(),
            selected_id: None,
            previous_id: None,
            pane: HostPane::Closed,
            form: HostFormState::new_empty(default_auto_warpify),
            opened_form: HostFormState::new_empty(default_auto_warpify),
            open_part: None,
            group_menu_open: false,
            notice: None,
            testing_connection: false,
            message: None,
            test_gen: 0,
        }
    }

    /// Whether only some of the hosts are on view.
    pub fn is_narrowed(&self) -> bool {
        !self.search.trim().is_empty() || self.filter != SshListFilter::All
    }

    pub fn last_visit_of(&self, host: &SshHostProfile) -> Option<i64> {
        self.host_visits
            .get(&host.id)
            .or_else(|| self.host_visits.get(&host.name))
            .copied()
    }

    pub fn toggle_nav_group(&mut self, name: &str) {
        if !self.nav_folded_groups.remove(name) {
            self.nav_folded_groups.insert(name.to_string());
        }
    }

    /// Groups default to folded unless explicitly expanded by the user.
    /// When a search query is active, matching groups auto-unfold so results are visible immediately
    /// unless manually folded during that query.
    pub fn is_group_folded(&self, name: &str) -> bool {
        let query = self.search.trim();
        if query.is_empty() {
            !self.expanded_groups.contains(name)
        } else {
            self.search_collapsed
                .as_ref()
                .is_some_and(|(q, folded)| q == query && folded.contains(name))
        }
    }

    /// Group fold state ignoring the host-list search box (used by the side window list).
    pub fn is_group_folded_unfiltered(&self, name: &str) -> bool {
        !self.expanded_groups.contains(name)
    }

    pub fn toggle_group(&mut self, name: &str) {
        let query = self.search.trim();
        if query.is_empty() {
            self.toggle_group_unfiltered(name);
        } else {
            let folded = match &mut self.search_collapsed {
                Some((q, set)) if q == query => set,
                slot => &mut slot.insert((query.to_string(), HashSet::new())).1,
            };
            if !folded.remove(name) {
                folded.insert(name.to_string());
            }
        }
    }

    pub fn toggle_group_unfiltered(&mut self, name: &str) {
        if !self.expanded_groups.remove(name) {
            self.expanded_groups.insert(name.to_string());
        }
    }

    pub fn unfold_group_and_ancestors(&mut self, name: &str) {
        let mut cur = name;
        loop {
            if !cur.is_empty() {
                self.expanded_groups.insert(cur.to_string());
                if let Some((_, folded)) = &mut self.search_collapsed {
                    folded.remove(cur);
                }
            }
            match cur.rsplit_once('/') {
                Some((parent, _)) => cur = parent,
                None => break,
            }
        }
    }

    pub fn unfold_ancestors(&mut self, name: &str) {
        let mut cur = name;
        while let Some((parent, _)) = cur.rsplit_once('/') {
            if !parent.is_empty() {
                self.expanded_groups.insert(parent.to_string());
                if let Some((_, folded)) = &mut self.search_collapsed {
                    folded.remove(parent);
                }
            }
            cur = parent;
        }
    }

    pub fn forget_deleted_groups(&mut self, deleted_groups: &HashSet<String>) {
        if deleted_groups.is_empty() {
            return;
        }
        let is_deleted = |name: &str| {
            deleted_groups
                .iter()
                .any(|deleted| term_ssh::group_matches_tree(name, deleted))
        };
        self.expanded_groups.retain(|name| !is_deleted(name));
        self.nav_folded_groups.retain(|name| !is_deleted(name));
        if let HostScope::Group(cur) = &self.scope
            && is_deleted(cur)
        {
            self.scope = HostScope::All;
        }
        if let Some((_, folded)) = &mut self.search_collapsed {
            folded.retain(|name| !is_deleted(name));
        }
    }

    pub fn say(&mut self, text: impl Into<String>, is_error: bool) {
        self.message = Some(FormMessage {
            text: text.into(),
            is_error,
            form: self.form.clone(),
        });
    }

    /// The last thing that was said, and whether it is an error. It goes when the form is changed,
    /// because it may not be true of the new one.
    pub fn message(&self) -> Option<(&str, bool)> {
        let message = self.message.as_ref()?;
        let is_true = !self.form.has_changed_since(&message.form);
        is_true.then_some((message.text.as_str(), message.is_error))
    }
}

#[derive(Clone, Debug)]
pub struct PasswordPromptState {
    pub profile: SshHostProfile,
    pub sidecar_for_tab: Option<uuid::Uuid>,
    pub password: String,
    pub save_to_vault: bool,
    pub error: Option<String>,
}

/// Interactive modal for managing the local AES-256-GCM Master-Password Vault
/// and portable encrypted backup export/import.
#[derive(Clone, Debug)]
pub enum VaultModalKind {
    SetMasterPassword,
    ChangeMasterPassword,
    Unlock {
        pending_connect: Option<Box<SshHostProfile>>,
        hint: Option<String>,
    },
    ExportEncrypted,
    ImportEncrypted {
        raw_json: String,
        filename: String,
    },
}

#[derive(Clone, Debug)]
pub struct VaultModalState {
    pub kind: VaultModalKind,
    pub current_password: String,
    pub new_password: String,
    pub confirm_password: String,
    pub focused: u8,
    pub show_password: bool,
    pub error: Option<String>,
}

impl VaultModalState {
    pub fn from_kind(kind: VaultModalKind) -> Self {
        Self {
            kind,
            current_password: String::new(),
            new_password: String::new(),
            confirm_password: String::new(),
            focused: 0,
            show_password: false,
            error: None,
        }
    }

    pub fn unlock(pending_connect: Option<SshHostProfile>, hint: Option<String>) -> Self {
        Self::from_kind(VaultModalKind::Unlock {
            pending_connect: pending_connect.map(Box::new),
            hint,
        })
    }

    pub fn field_count(&self) -> u8 {
        match &self.kind {
            VaultModalKind::Unlock { .. } | VaultModalKind::ImportEncrypted { .. } => 1,
            VaultModalKind::SetMasterPassword | VaultModalKind::ExportEncrypted => 2,
            VaultModalKind::ChangeMasterPassword => 3,
        }
    }

    pub fn active_field_mut(&mut self) -> &mut String {
        match (&self.kind, self.focused) {
            (VaultModalKind::Unlock { .. } | VaultModalKind::ImportEncrypted { .. }, _) => {
                &mut self.current_password
            }
            (VaultModalKind::SetMasterPassword | VaultModalKind::ExportEncrypted, 0) => {
                &mut self.new_password
            }
            (VaultModalKind::SetMasterPassword | VaultModalKind::ExportEncrypted, _) => {
                &mut self.confirm_password
            }
            (VaultModalKind::ChangeMasterPassword, 0) => &mut self.current_password,
            (VaultModalKind::ChangeMasterPassword, 1) => &mut self.new_password,
            (VaultModalKind::ChangeMasterPassword, _) => &mut self.confirm_password,
        }
    }

    pub fn field_value(&self, idx: u8) -> &str {
        match (&self.kind, idx) {
            (VaultModalKind::Unlock { .. } | VaultModalKind::ImportEncrypted { .. }, _) => {
                &self.current_password
            }
            (VaultModalKind::SetMasterPassword | VaultModalKind::ExportEncrypted, 0) => {
                &self.new_password
            }
            (VaultModalKind::SetMasterPassword | VaultModalKind::ExportEncrypted, _) => {
                &self.confirm_password
            }
            (VaultModalKind::ChangeMasterPassword, 0) => &self.current_password,
            (VaultModalKind::ChangeMasterPassword, 1) => &self.new_password,
            (VaultModalKind::ChangeMasterPassword, _) => &self.confirm_password,
        }
    }

    pub fn cycle_focus(&mut self, reverse: bool) {
        let count = self.field_count();
        if count <= 1 {
            return;
        }
        self.focused = if reverse {
            (self.focused + count - 1) % count
        } else {
            (self.focused + 1) % count
        };
    }
}

#[derive(Clone, Debug)]
pub struct HistoryModalState {
    pub query: String,
    pub results: Vec<HistoryEntry>,
    pub selected: usize,
}

#[derive(Clone, Debug)]
pub struct QuickConnectState {
    pub query: String,
    pub selected: usize,
    pub category: crate::command_palette::PaletteCategory,
}

/// Keeps a dialog that asks for consent from taking a key or click that was not meant for it.
#[derive(Clone, Debug)]
pub struct ConsentGate {
    shown_at: Instant,
    last_key_at: Instant,
    /// The dialog came up on its own, so the user may still be typing somewhere else.
    uninvited: bool,
}

impl ConsentGate {
    /// For a dialog that the user has just brought up with a key of their own.
    pub fn expected() -> Self {
        Self::shown(false, Instant::now())
    }

    pub fn uninvited() -> Self {
        Self::shown(true, Instant::now())
    }

    fn shown(uninvited: bool, at: Instant) -> Self {
        Self {
            shown_at: at,
            last_key_at: at,
            uninvited,
        }
    }

    fn pause(&self) -> Duration {
        Duration::from_millis(if self.uninvited { 600 } else { 300 })
    }

    pub fn accepts_click(&self, now: Instant) -> bool {
        now.duration_since(self.shown_at) >= self.pause()
    }

    pub fn accepts_key(&mut self, now: Instant) -> bool {
        let accepted = now.duration_since(self.last_key_at) >= self.pause();
        if self.uninvited {
            // Someone who goes on typing has not seen it yet.
            self.last_key_at = now;
        }
        accepted
    }
}

/// Interactive approval dialog popped up when an external AI calls a write/high-risk MCP tool.
pub struct McpApprovalModalState {
    pub request: McpApprovalRequest,
    pub reply: Option<oneshot::Sender<bool>>,
    pub gate: ConsentGate,
}

/// Production Safety Guard confirmation dialog for human-typed high-risk commands.
#[derive(Clone, Debug)]
pub struct DangerConfirmState {
    /// Where the command goes. Another tab may have come to the front by the time it is confirmed.
    pub sessions: Vec<Uuid>,
    pub gate: ConsentGate,
    /// The production hosts among them.
    pub hosts: String,
    pub command: String,
    pub assessment: CommandAssessment,
}

/// Ops Workflows / Snippets modal (`⌘⇧P`) with parameter filling + inline snippet creation.
#[derive(Clone, Debug)]
pub struct SnippetsModalState {
    pub query: String,
    pub selected: usize,
    pub param_values: HashMap<String, String>,
    /// `None` = search box focused; `Some(idx)` = parameter input `idx` focused.
    pub focused_param: Option<usize>,
    pub creating: bool,
    pub new_name: String,
    pub new_category: String,
    pub new_command: String,
    pub new_desc: String,
    pub create_field: u8,
}

impl SnippetsModalState {
    pub fn new() -> Self {
        Self {
            query: String::new(),
            selected: 0,
            param_values: HashMap::new(),
            focused_param: None,
            creating: false,
            new_name: String::new(),
            new_category: "自定义".into(),
            new_command: String::new(),
            new_desc: String::new(),
            create_field: 0,
        }
    }

    pub fn active_create_mut(&mut self) -> &mut String {
        match self.create_field {
            0 => &mut self.new_name,
            1 => &mut self.new_category,
            2 => &mut self.new_command,
            _ => &mut self.new_desc,
        }
    }
}

/// Create a new ego-lite style User Space modal.
#[derive(Clone, Debug)]
pub struct NewSpaceModalState {
    pub name: String,
    pub color_hex: String,
    pub bound_group: Option<String>,
}

impl NewSpaceModalState {
    pub fn new() -> Self {
        Self {
            name: String::new(),
            color_hex: "#2aa198".into(),
            bound_group: None,
        }
    }
}

/// Interactive modal for browsing & importing themes directly from
/// `https://github.com/mbadolato/iterm2-color-schemes` or any `.itermcolors` URL.
#[derive(Clone, Debug)]
pub struct ThemeImportModalState {
    pub query: String,
    pub catalog: Vec<String>,
    pub loading_catalog: bool,
    pub importing: Option<String>,
    pub error: Option<String>,
}

impl ThemeImportModalState {
    pub fn new(cached_catalog: Vec<String>) -> Self {
        let loading = cached_catalog.is_empty();
        Self {
            query: String::new(),
            catalog: cached_catalog,
            loading_catalog: loading,
            importing: None,
            error: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyModalMode {
    Generate,
    ImportPem,
}

#[derive(Clone, Debug)]
pub struct KeyCreateModalState {
    pub mode: KeyModalMode,
    pub name: String,
    pub algorithm: SshKeyAlgorithm,
    pub comment: String,
    pub pem_text: String,
    pub passphrase: String,
    pub save_passphrase: bool,
    pub load_into_agent: bool,
    /// Active input field:
    /// - Generate: 0=name, 1=comment, 2=passphrase
    /// - ImportPem: 0=name, 1=pem_text, 2=passphrase
    pub focused: u8,
    pub error: Option<String>,
}

impl KeyCreateModalState {
    pub fn new_generate() -> Self {
        let user = std::env::var("USER").unwrap_or_else(|_| "user".into());
        Self {
            mode: KeyModalMode::Generate,
            name: "id_ed25519_work".into(),
            algorithm: SshKeyAlgorithm::Ed25519,
            comment: format!("{user}@tact"),
            pem_text: String::new(),
            passphrase: String::new(),
            save_passphrase: true,
            load_into_agent: true,
            focused: 0,
            error: None,
        }
    }

    pub fn new_import_pem() -> Self {
        Self {
            mode: KeyModalMode::ImportPem,
            name: "imported_key".into(),
            algorithm: SshKeyAlgorithm::Ed25519,
            comment: String::new(),
            pem_text: String::new(),
            passphrase: String::new(),
            save_passphrase: true,
            load_into_agent: true,
            focused: 0,
            error: None,
        }
    }

    pub fn active_field_mut(&mut self) -> &mut String {
        match (self.mode, self.focused) {
            (_, 0) => &mut self.name,
            (KeyModalMode::Generate, 1) => &mut self.comment,
            (KeyModalMode::ImportPem, 1) => &mut self.pem_text,
            _ => &mut self.passphrase,
        }
    }

    pub fn cycle_focus(&mut self, reverse: bool) {
        self.focused = if reverse {
            (self.focused + 2) % 3
        } else {
            (self.focused + 1) % 3
        };
    }
}

#[derive(Clone, Debug)]
pub struct KeyDeployModalState {
    pub key_name: String,
    pub public_key_openssh: String,
    pub busy_host: Option<String>,
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
pub struct KeyAgentUnlockModalState {
    pub key_name: String,
    pub private_path: PathBuf,
    pub passphrase: String,
    pub save_to_vault: bool,
    pub error: Option<String>,
}

/// What happens once the user has agreed to it in the shared confirmation dialog.
#[derive(Clone, Debug)]
pub enum ConfirmedAction {
    /// Hosts by their ids, and groups by their names.
    RemoveHosts {
        hosts: HashSet<String>,
        groups: HashSet<String>,
    },
    DeleteSshKey {
        name: String,
        path: PathBuf,
    },
    DeleteRemoteEntry {
        path: String,
        is_dir: bool,
    },
    GiveMcpFullAccess,
}

#[derive(Clone, Debug)]
pub struct ConfirmState {
    pub title: String,
    /// What exactly it is about, shown in monospace (path, address…).
    pub subjects: Vec<String>,
    /// Consequence in one sentence.
    pub detail: String,
    /// What the button says that does it.
    pub confirm: &'static str,
    pub action: ConfirmedAction,
    /// Another way, with its own button. Enter does neither then.
    pub instead: Option<(&'static str, ConfirmedAction)>,
}

impl ConfirmState {
    /// Before hosts are deleted, and `groups` by their names with everything in them.
    pub fn hosts(hosts: &[SshHostProfile], groups: &[String]) -> Self {
        let (title, subjects) = match (hosts, groups) {
            ([host], []) => (
                format!("删除主机「{}」？", host.name),
                vec![host.display_address()],
            ),
            _ => {
                let groups_first = groups.iter().map(|name| format!("分组 {}", spaced(name)));
                (
                    format!("删除 {}？", how_many(hosts.len(), groups.len())),
                    groups_first.chain(hosts.iter().map(in_one_line)).collect(),
                )
            }
        };
        Self {
            title,
            subjects,
            detail: match hosts.is_empty() {
                true => "分组里没有主机。".into(),
                false => format!("只删除这里的记录，服务器不受影响。{}", what_is_lost()),
            },
            confirm: "删除",
            action: ConfirmedAction::RemoveHosts {
                hosts: hosts.iter().map(|host| host.id.clone()).collect(),
                groups: groups.iter().cloned().collect(),
            },
            instead: None,
        }
    }

    /// Before a group is deleted that has `hosts` in it, and so many groups below it.
    pub fn group(name: &str, hosts: &[SshHostProfile], below: usize) -> Self {
        let (above, leaf) = name.rsplit_once('/').unwrap_or((DEFAULT_GROUP, name));
        let groups = HashSet::from([name.to_string()]);
        Self {
            title: format!("删除分组「{leaf}」？"),
            subjects: hosts.iter().map(in_one_line).collect(),
            detail: format!(
                "里面有 {}。可以只删分组，主机移到「{}」；也可以连主机一起删，{}",
                how_many(hosts.len(), below),
                spaced(above),
                what_is_lost(),
            ),
            confirm: "连主机一起删",
            action: ConfirmedAction::RemoveHosts {
                hosts: hosts.iter().map(|host| host.id.clone()).collect(),
                groups: groups.clone(),
            },
            instead: Some((
                "只删分组",
                ConfirmedAction::RemoveHosts {
                    hosts: HashSet::new(),
                    groups,
                },
            )),
        }
    }

    pub fn ssh_key(name: String, path: PathBuf) -> Self {
        Self {
            title: format!("删除密钥「{name}」？"),
            subjects: vec![path.display().to_string()],
            detail: "私钥和公钥两个文件都会删掉，不能恢复。只能用它登录的主机以后就连不上了。"
                .into(),
            confirm: "删除",
            action: ConfirmedAction::DeleteSshKey { name, path },
            instead: None,
        }
    }

    pub fn remote_entry(path: String, is_dir: bool) -> Self {
        Self {
            title: if is_dir {
                "删除服务器上的文件夹？".into()
            } else {
                "删除服务器上的文件？".into()
            },
            subjects: vec![path.clone()],
            detail: "会直接从服务器上删掉，不能恢复。".into(),
            confirm: "删除",
            action: ConfirmedAction::DeleteRemoteEntry { path, is_dir },
            instead: None,
        }
    }

    pub fn mcp_full_access() -> Self {
        Self {
            title: "让 AI 完全访问？".into(),
            subjects: Vec::new(),
            detail: "之后 AI 工具在所有主机上的命令和文件操作都直接执行，不再弹窗，\
                     包括删除文件、重启服务，也包括生产主机。每次调用仍会留下记录。"
                .into(),
            confirm: "开启",
            action: ConfirmedAction::GiveMcpFullAccess,
            instead: None,
        }
    }
}

/// `机房 / 一柜`
fn spaced(group: &str) -> String {
    group.replace('/', " / ")
}

fn in_one_line(host: &SshHostProfile) -> String {
    format!("{}  {}", host.name, host.display_address())
}

/// What goes along with a host. Nothing can be taken out of a vault that is locked.
fn what_is_lost() -> &'static str {
    match term_ssh::vault_status() {
        VaultStatus::Locked => "不能恢复。保险库锁着，存在里面的密码会留下。",
        _ => "存的密码也会删掉，不能恢复。",
    }
}

#[derive(Clone, Debug)]
pub struct QuitConfirmState {
    pub ssh_sessions: usize,
    pub active_transfers: usize,
    pub active_tunnels: usize,
    /// When `true`, confirming quits the entire application (`⌘Q`); otherwise closes the current window.
    pub quit_app: bool,
}

#[derive(Clone, Debug)]
pub struct RemoteFileEditorState {
    pub tab_id: Uuid,
    pub remote_path: String,
    pub file_name: String,
    pub editor: InputEditor,
    pub original_text: String,
    pub loading: bool,
    pub saving: bool,
    pub error: Option<String>,
    pub status: Option<String>,
    pub scroll_handle: ScrollHandle,
}

impl RemoteFileEditorState {
    pub fn new_loading(tab_id: Uuid, remote_path: String) -> Self {
        let file_name = remote_path
            .rsplit('/')
            .find(|s| !s.is_empty())
            .unwrap_or(&remote_path)
            .to_string();
        Self {
            tab_id,
            remote_path,
            file_name,
            editor: InputEditor::new(),
            original_text: String::new(),
            loading: true,
            saving: false,
            error: None,
            status: None,
            scroll_handle: ScrollHandle::new(),
        }
    }

    pub fn is_dirty(&self) -> bool {
        !self.loading && self.editor.text() != self.original_text
    }
}

#[derive(Clone, Debug)]
pub struct SftpRenameModalState {
    pub tab_id: Uuid,
    pub old_path: String,
    pub new_name: String,
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
pub struct SftpChmodModalState {
    pub tab_id: Uuid,
    pub remote_path: String,
    pub name: String,
    pub mode_octal: String,
    pub mode_bits: u32,
    pub error: Option<String>,
}

impl SftpChmodModalState {
    pub fn new(tab_id: Uuid, remote_path: String, name: String, raw_mode: u32) -> Self {
        let bits = if raw_mode == 0 {
            0o644
        } else {
            raw_mode & 0o7777
        };
        Self {
            tab_id,
            remote_path,
            name,
            mode_octal: format_octal_mode(bits),
            mode_bits: bits,
            error: None,
        }
    }

    pub fn toggle_bit(&mut self, mask: u32) {
        self.mode_bits ^= mask;
        self.mode_octal = format_octal_mode(self.mode_bits);
        self.error = None;
    }

    pub fn sync_bits_from_octal(&mut self) {
        if let Some(m) = term_ssh::parse_octal_mode(&self.mode_octal) {
            self.mode_bits = m;
            self.error = None;
        }
    }
}

#[derive(Clone, Debug)]
pub struct FleetRunState {
    pub selected_host_ids: HashSet<String>,
    pub command: String,
    pub concurrency: usize,
    pub running: bool,
    pub results: Vec<term_ssh::FleetHostResult>,
    pub filter_hash: Option<u64>,
    /// Requires explicit confirmation when executing write/high-risk commands on production hosts.
    pub pending_prod_warning: Option<String>,
    pub notice: Option<(String, bool)>,
    pub run_id: u64,
}

impl FleetRunState {
    /// The page comes up. Opened anew, it starts without any host: a command must only ever reach
    /// the ones that have been ticked for it.
    pub fn page_shown(&mut self, was_open: bool) {
        if !was_open {
            self.selected_host_ids.clear();
            self.pending_prod_warning = None;
            self.notice = None;
        }
    }

    /// Tick all of `ids`, or untick them if they are all ticked already.
    pub fn toggle_hosts(&mut self, ids: &[String]) {
        if ids.iter().all(|id| self.selected_host_ids.contains(id)) {
            self.selected_host_ids.retain(|id| !ids.contains(id));
        } else {
            self.selected_host_ids.extend(ids.iter().cloned());
        }
        // A pending confirmation counts only for the hosts it was asked for, and a hint about
        // missing hosts is out of date.
        self.pending_prod_warning = None;
        self.notice = None;
    }

    /// Start a run with a row for each host. `None` as long as another one is going: it would
    /// execute the command on every host once more.
    pub fn begin(&mut self, rows: Vec<term_ssh::FleetHostResult>) -> Option<u64> {
        if self.running {
            return None;
        }
        self.pending_prod_warning = None;
        self.notice = None;
        self.filter_hash = None;
        self.running = true;
        self.run_id = self.run_id.wrapping_add(1);
        self.results = rows;
        Some(self.run_id)
    }

    /// Run number `run_id` is over. Returns whether that is the one on the page.
    pub fn finish(&mut self, run_id: u64) -> bool {
        let is_shown = self.run_id == run_id;
        if is_shown {
            self.running = false;
        }
        is_shown
    }
}

impl Default for FleetRunState {
    fn default() -> Self {
        Self {
            selected_host_ids: HashSet::new(),
            command: "uptime && df -h /".into(),
            concurrency: 8,
            running: false,
            results: Vec::new(),
            filter_hash: None,
            pending_prod_warning: None,
            notice: None,
            run_id: 0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ContainersModalState {
    pub session_id: Uuid,
    pub host_label: String,
    pub query: String,
    pub loading: bool,
    pub snapshot: term_session::ContainerSnapshot,
}

pub enum ActiveModal {
    None,
    PasswordPrompt(Box<PasswordPromptState>),
    LoginQuestion(Box<LoginQuestionState>),
    VaultPrompt(Box<VaultModalState>),
    ThemeImport(Box<ThemeImportModalState>),
    KeyCreate(Box<KeyCreateModalState>),
    KeyDeploy(Box<KeyDeployModalState>),
    KeyAgentUnlock(Box<KeyAgentUnlockModalState>),
    HistorySearch(HistoryModalState),
    QuickConnect(QuickConnectState),
    McpApproval(Box<McpApprovalModalState>),
    DangerConfirm(Box<DangerConfirmState>),
    UploadConfirm(Box<crate::upload_ui::PlannedUpload>),
    QuitConfirm(QuitConfirmState),
    Confirm(Box<ConfirmState>),
    RemoteFileEditor(Box<RemoteFileEditorState>),
    SftpRename(SftpRenameModalState),
    SftpChmod(SftpChmodModalState),
    Containers(Box<ContainersModalState>),
    Snippets(Box<SnippetsModalState>),
    NewSpace(NewSpaceModalState),
    UpdatePrompt,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_only_stops_at_fields_that_are_on_the_screen() {
        let mut form = HostFormState::new_empty(true);
        form.auth = SshAuthMethod::PrivateKey;
        form.bastion_mode = BastionMode::ProxyJumpChain;
        let folded = form.visible_fields(None);
        assert!(folded.contains(&HostFormField::IdentityFile));
        assert!(!folded.contains(&HostFormField::ProxyJump));

        let way = Some(FormPart::Way);
        let mut seen = vec![form.focused];
        form.move_focus(false, way);
        while form.focused != seen[0] {
            seen.push(form.focused);
            form.move_focus(false, way);
        }
        assert_eq!(seen, form.visible_fields(way));
        assert!(seen.contains(&HostFormField::ProxyJump));
        form.move_focus(true, way);
        assert_eq!(Some(&form.focused), seen.last());

        // The part with the field has been folded up in the meantime.
        form.focused = HostFormField::ProxyJump;
        form.move_focus(false, None);
        assert_eq!(form.focused, HostFormField::Name);
    }

    #[test]
    fn jumpserver_wants_its_own_account_and_the_one_on_the_asset() {
        let mut form = HostFormState::new_empty(true);
        form.host = "jump.company.com".into();
        form.user = "somebody".into();
        form.port = "2222".into();
        form.bastion_mode = BastionMode::JumpServerDirect;
        let fields = form.visible_fields(Some(FormPart::Way));
        assert!(!fields.contains(&HostFormField::User));
        assert!(fields.contains(&HostFormField::JumpServerUser));
        let login = |form: &HostFormState| {
            let made = form.to_profile();
            made.map(|(profile, _, _)| profile.effective_ssh_user())
        };

        // The name for other hosts would only be a failed login.
        assert_eq!(login(&form), Err("请填写 JumpServer 登录账号".into()));
        form.jumpserver_user = " alice@company.com ".into();
        // Without an asset it is the menu.
        assert_eq!(login(&form), Ok("alice@company.com".into()));
        form.target_asset = "10.0.0.5".into();
        assert_eq!(login(&form), Ok("alice@company.com#root#10.0.0.5".into()));
        form.jumpserver_system_user = " ".into();
        assert_eq!(login(&form), Err("请填写资产系统用户".into()));

        // Hosts from elsewhere may have the account in the usual place.
        let mut host = SshHostProfile::new("db-01", "jump.company.com", "alice");
        host.bastion_mode = BastionMode::JumpServerDirect;
        assert_eq!(
            login(&HostFormState::from_profile(&host)),
            Ok("alice".into())
        );
        host.bastion_mode = BastionMode::Direct;
        assert_eq!(HostFormState::from_profile(&host).jumpserver_user, "");
    }

    #[test]
    fn what_was_said_of_a_form_goes_when_it_is_changed() {
        let mut page = SshManagerState::new(true);
        assert_eq!(page.message(), None);
        let missing = page.form.to_profile().expect_err("there is no address");
        page.say(missing, true);
        page.form.focused = HostFormField::Host;
        assert_eq!(page.message(), Some(("请填写地址", true)));
        page.form.host.push_str("10.0.0.5");
        assert_eq!(page.message(), None);

        // The last one counts, not the worst.
        page.say("端口要在 1 到 65535 之间", true);
        page.say("能登录，80ms", false);
        assert_eq!(page.message(), Some(("能登录，80ms", false)));
        page.form.password.push('x');
        assert_eq!(page.message(), None);
    }

    #[test]
    fn a_form_has_changed_when_something_would_get_lost() {
        let opened = HostFormState::new_empty(true);
        let mut form = opened.clone();
        form.focused = HostFormField::Host;
        form.show_password = true;
        assert!(!form.has_changed_since(&opened));
        form.host.push('1');
        assert!(form.has_changed_since(&opened));
    }

    #[test]
    fn consent_is_not_taken_from_keys_meant_for_something_else() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);

        // Someone is typing a command and ends it with Enter while the dialog comes up.
        let mut gate = ConsentGate::shown(true, start);
        for ms in [100, 350, 700, 1200] {
            assert!(!gate.accepts_key(at(ms)), "{ms}");
        }
        // Then they see it.
        assert!(gate.accepts_key(at(2000)));

        // The Enter that ran the command bounces, a later one is an answer.
        let mut gate = ConsentGate::shown(false, start);
        assert!(!gate.accepts_key(at(120)));
        assert!(gate.accepts_key(at(400)));

        // Clicking again does not make anyone wait longer.
        let gate = ConsentGate::shown(true, start);
        assert!(!gate.accepts_click(at(300)));
        assert!(gate.accepts_click(at(650)));
    }

    #[test]
    fn ssh_host_groups_default_to_collapsed_and_toggle_cleanly() {
        let mut state = SshManagerState::new(true);

        // Every group starts collapsed by default.
        for group in ["默认分组", "生产环境", "生产环境/华东/核心", "ssh config"] {
            assert!(state.is_group_folded(group), "{group} should start folded");
            assert!(
                state.is_group_folded_unfiltered(group),
                "{group} should start folded in side window list"
            );
        }

        // Toggling expands just the clicked group, and toggling again folds it back.
        state.toggle_group("默认分组");
        assert!(!state.is_group_folded("默认分组"));
        assert!(state.is_group_folded("生产环境"));
        state.toggle_group("默认分组");
        assert!(state.is_group_folded("默认分组"));

        // Creating a subgroup unfolds ancestors while keeping the new subgroup itself folded.
        state.unfold_ancestors("生产环境/华东");
        assert!(!state.is_group_folded("生产环境"));
        assert!(state.is_group_folded("生产环境/华东"));

        // Creating/saving a host in a nested group unfolds the group and its ancestor chain.
        state.unfold_group_and_ancestors("测试环境/上海/网关");
        assert!(!state.is_group_folded("测试环境"));
        assert!(!state.is_group_folded("测试环境/上海"));
        assert!(!state.is_group_folded("测试环境/上海/网关"));

        // Active search auto-unfolds matching groups without mutating baseline fold state.
        state.search = "192.168".into();
        assert!(!state.is_group_folded("默认分组"));
        state.toggle_group("默认分组");
        assert!(state.is_group_folded("默认分组"));
        assert!(state.is_group_folded_unfiltered("默认分组"));

        // Clearing search restores the baseline collapsed state.
        state.search.clear();
        assert!(state.is_group_folded("默认分组"));

        // Deleting an expanded group forgets its expanded state so recreating it starts folded.
        state.forget_deleted_groups(&HashSet::from(["测试环境".to_string()]));
        assert!(state.is_group_folded("测试环境"));
        assert!(state.is_group_folded("测试环境/上海/网关"));
    }
}
