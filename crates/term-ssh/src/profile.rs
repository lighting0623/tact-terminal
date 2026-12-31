use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::rdp::{RdpSettings, parse_rdp_file};

/// Connection protocol for a managed host asset (SSH terminal or Windows RDP desktop).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostProtocol {
    #[default]
    Ssh,
    Rdp,
}

impl HostProtocol {
    pub const ALL: [HostProtocol; 2] = [HostProtocol::Ssh, HostProtocol::Rdp];

    pub fn label(self) -> &'static str {
        match self {
            HostProtocol::Ssh => "SSH 终端",
            HostProtocol::Rdp => "RDP 远程桌面",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SshAuthMethod {
    #[default]
    Auto,
    Agent,
    PrivateKey,
    Password,
}

/// How the SSH connection reaches the target host (directly, over a multi-hop ProxyJump, or
/// through the direct asset login of a JumpServer).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BastionMode {
    /// Standard direct SSH connection. Hosts that were once logged in to by a script for other
    /// bastions end up here as well.
    #[default]
    #[serde(alias = "bastion_expect")]
    Direct,
    /// Multi-hop SSH ProxyJump chain (`jump1,jump2` -> target).
    ProxyJumpChain,
    /// JumpServer KoKo direct asset login (`jms_user@sys_user@asset_ip` on port 2222).
    JumpServerDirect,
}

impl BastionMode {
    pub const ALL: [BastionMode; 3] = [
        BastionMode::Direct,
        BastionMode::ProxyJumpChain,
        BastionMode::JumpServerDirect,
    ];

    pub fn label(self) -> &'static str {
        match self {
            BastionMode::Direct => "普通直连",
            BastionMode::ProxyJumpChain => "SSH 跳板链",
            BastionMode::JumpServerDirect => "JumpServer 直连",
        }
    }

    pub fn short_badge(self) -> Option<&'static str> {
        match self {
            BastionMode::Direct => None,
            BastionMode::ProxyJumpChain => Some("跳板链"),
            BastionMode::JumpServerDirect => Some("JumpServer"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForwardKind {
    /// Local port forward (`-L bind_host:bind_port -> target_host:target_port`).
    #[default]
    Local,
    /// Remote port forward (`-R bind_host:bind_port -> target_host:target_port`).
    Remote,
    /// Dynamic SOCKS5 proxy (`-D bind_host:bind_port`).
    DynamicSocks5,
}

impl ForwardKind {
    pub const ALL: [ForwardKind; 3] = [
        ForwardKind::Local,
        ForwardKind::Remote,
        ForwardKind::DynamicSocks5,
    ];

    pub fn flag(self) -> &'static str {
        match self {
            ForwardKind::Local => "-L 本地",
            ForwardKind::Remote => "-R 远端",
            ForwardKind::DynamicSocks5 => "-D SOCKS5",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortForwardRule {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub kind: ForwardKind,
    #[serde(default = "default_bind_host")]
    pub bind_host: String,
    pub bind_port: u16,
    #[serde(default = "default_bind_host")]
    pub target_host: String,
    #[serde(default)]
    pub target_port: u16,
    #[serde(default)]
    pub auto_start: bool,
    /// Keeps this tunnel alive in the background daemon with automatic reconnect, even without an
    /// open terminal tab.
    #[serde(default)]
    pub keep_alive: bool,
}

fn default_bind_host() -> String {
    "127.0.0.1".to_string()
}

impl PortForwardRule {
    pub fn new_local(
        name: impl Into<String>,
        bind_port: u16,
        target_host: impl Into<String>,
        target_port: u16,
    ) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            name: name.into(),
            kind: ForwardKind::Local,
            bind_host: "127.0.0.1".into(),
            bind_port,
            target_host: target_host.into(),
            target_port,
            auto_start: false,
            keep_alive: false,
        }
    }

    pub fn summary(&self) -> String {
        match self.kind {
            ForwardKind::Local => format!(
                "{}:{} → {}:{}",
                self.bind_host, self.bind_port, self.target_host, self.target_port
            ),
            ForwardKind::Remote => format!(
                "远端 {}:{} → 本地 {}:{}",
                self.bind_host, self.bind_port, self.target_host, self.target_port
            ),
            ForwardKind::DynamicSocks5 => {
                format!("SOCKS5 {}:{}", self.bind_host, self.bind_port)
            }
        }
    }
}

/// Virtual group holding hosts auto-imported from OpenSSH config. It is never persisted, and its
/// slashes are a file path, not a subgroup hierarchy.
pub const SSH_CONFIG_GROUP: &str = "~/.ssh/config";

/// Named SSH host group with color accent and optional production safety guard flag.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshHostGroup {
    pub id: String,
    pub name: String,
    #[serde(default = "default_badge_color")]
    pub color_hex: String,
    /// Marks hosts in this group as production so high-risk commands show a safety guard modal
    /// and a warning top stripe.
    #[serde(default)]
    pub is_production: bool,
    #[serde(default)]
    pub description: String,
}

/// Normalize a hierarchical group path (`/`-separated) and migrate legacy slash-containing
/// default names so subgroup splitting is always unambiguous.
pub fn normalize_group_path(raw: &str) -> String {
    let trimmed = raw.trim();
    match trimmed {
        "" | "Default" => return default_group_name(),
        "堡垒机 / 跳板机" => return "堡垒机·跳板机".to_string(),
        "Windows / RDP" => return "Windows RDP".to_string(),
        _ => {}
    }
    let parts: Vec<&str> = trimmed
        .split('/')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if parts.is_empty() {
        default_group_name()
    } else {
        parts.join("/")
    }
}

/// Returns `true` if `candidate` equals `ancestor` or is a nested subgroup inside `ancestor`.
pub fn group_matches_tree(candidate: &str, ancestor: &str) -> bool {
    if candidate == ancestor {
        return true;
    }
    candidate
        .strip_prefix(ancestor)
        .is_some_and(|rest| rest.starts_with('/'))
}

impl SshHostGroup {
    pub fn new(name: impl Into<String>, color_hex: impl Into<String>, is_production: bool) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            name: normalize_group_path(&name.into()),
            color_hex: color_hex.into(),
            is_production,
            description: String::new(),
        }
    }

    pub fn parent_path(&self) -> Option<&str> {
        self.name.rsplit_once('/').map(|(p, _)| p)
    }

    pub fn leaf_name(&self) -> &str {
        if self.name == SSH_CONFIG_GROUP {
            return SSH_CONFIG_GROUP;
        }
        self.name
            .rsplit_once('/')
            .map_or(self.name.as_str(), |(_, l)| l)
    }

    pub fn depth(&self) -> usize {
        if self.name == SSH_CONFIG_GROUP {
            return 0;
        }
        self.name.matches('/').count()
    }

    pub fn display_breadcrumb(&self) -> String {
        self.name.replace('/', " / ")
    }

    pub fn is_descendant_of(&self, ancestor: &str) -> bool {
        self.name != ancestor && group_matches_tree(&self.name, ancestor)
    }

    pub fn defaults() -> Vec<Self> {
        vec![
            Self {
                id: "group-default".into(),
                name: "默认分组".into(),
                color_hex: "#268bd2".into(),
                is_production: false,
                description: "日常连接主机".into(),
            },
            Self {
                id: "group-prod".into(),
                name: "生产环境".into(),
                color_hex: "#dc322f".into(),
                is_production: true,
                description: "开启高危命令二次确认护栏".into(),
            },
            Self {
                id: "group-staging".into(),
                name: "测试环境".into(),
                color_hex: "#2aa198".into(),
                is_production: false,
                description: "预发与测试集群".into(),
            },
            Self {
                id: "group-bastion".into(),
                name: "堡垒机·跳板机".into(),
                color_hex: "#b58900".into(),
                is_production: false,
                description: "JumpServer 与内网中转节点".into(),
            },
            Self {
                id: "group-rdp".into(),
                name: "Windows RDP".into(),
                color_hex: "#6c71c4".into(),
                is_production: false,
                description: "Windows 远程桌面资产（支持经由 SSH 堡垒机隧道穿透）".into(),
            },
        ]
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshHostProfile {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub protocol: HostProtocol,
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default = "default_user")]
    pub user: String,
    #[serde(default = "default_group_name")]
    pub group: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub auth: SshAuthMethod,
    #[serde(default)]
    pub identity_file: Option<String>,
    /// Enable SSH Agent Forwarding (`ForwardAgent yes` / `-A`) for this host.
    #[serde(default)]
    pub forward_agent: bool,
    /// Comma-separated ProxyJump chain (`jump1,jump2` or `user@host:port`).
    /// For RDP hosts, specifies the SSH bastion/jump host used to tunnel TCP 3389!
    #[serde(default)]
    pub proxy_jump: Option<String>,
    #[serde(default)]
    pub bastion_mode: BastionMode,
    #[serde(default)]
    pub rdp: RdpSettings,
    /// JumpServer login username (when `bastion_mode == JumpServerDirect`).
    #[serde(default)]
    pub jumpserver_user: Option<String>,
    /// Target asset system user on JumpServer (e.g. `root` or `ubuntu`).
    #[serde(default)]
    pub jumpserver_system_user: Option<String>,
    /// Target asset IP / hostname / ID on JumpServer.
    #[serde(default)]
    pub target_asset: Option<String>,
    /// Whether a Base32 TOTP 2FA secret is stored in the local encrypted vault for this host.
    #[serde(default)]
    pub has_totp: bool,
    /// SSH keepalive heartbeat interval in seconds (0 disables keepalive).
    #[serde(default = "default_keepalive")]
    pub keepalive_secs: u16,
    /// Saved SSH port forwarding rules (`-L` / `-R` / `-D`).
    #[serde(default)]
    pub port_forwards: Vec<PortForwardRule>,
    #[serde(default)]
    pub notes: String,
    #[serde(default = "default_true")]
    pub auto_warpify: bool,
    #[serde(default)]
    pub from_ssh_config: bool,
    #[serde(default)]
    pub favorite: bool,
    #[serde(default = "default_badge_color")]
    pub color_hex: String,
}

fn default_port() -> u16 {
    22
}

fn default_user() -> String {
    std::env::var("USER").unwrap_or_else(|_| "root".to_string())
}

fn default_group_name() -> String {
    "默认分组".to_string()
}

fn default_keepalive() -> u16 {
    15
}

fn default_true() -> bool {
    true
}

fn default_badge_color() -> String {
    "#268bd2".to_string()
}

impl SshHostProfile {
    pub fn new(name: impl Into<String>, host: impl Into<String>, user: impl Into<String>) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            name: name.into(),
            protocol: HostProtocol::Ssh,
            host: host.into(),
            port: 22,
            user: user.into(),
            group: default_group_name(),
            tags: Vec::new(),
            auth: SshAuthMethod::Auto,
            identity_file: None,
            forward_agent: false,
            proxy_jump: None,
            bastion_mode: BastionMode::Direct,
            rdp: RdpSettings::default(),
            jumpserver_user: None,
            jumpserver_system_user: None,
            target_asset: None,
            has_totp: false,
            keepalive_secs: default_keepalive(),
            port_forwards: Vec::new(),
            notes: String::new(),
            auto_warpify: true,
            from_ssh_config: false,
            favorite: false,
            color_hex: default_badge_color(),
        }
    }

    pub fn is_jumpserver(&self) -> bool {
        self.bastion_mode == BastionMode::JumpServerDirect
    }

    /// The name to log in with. For JumpServer it is `user@account@asset`: the way to an asset is
    /// part of the name there. With anything less than that it shows its menu.
    pub fn effective_ssh_user(&self) -> String {
        if !self.is_jumpserver() {
            return self.user.clone();
        }
        let given = |text: &Option<String>| {
            let text = text.as_deref().map(str::trim);
            text.filter(|text| !text.is_empty()).map(str::to_string)
        };
        let user = given(&self.jumpserver_user).unwrap_or_else(|| self.user.clone());
        let account = given(&self.jumpserver_system_user);
        let (Some(account), Some(asset)) = (account, given(&self.target_asset)) else {
            return user;
        };
        let parts = [user, account, asset];
        // JumpServer also takes this one, for names that have an `@` of their own.
        let separator = match parts.iter().any(|part| part.contains('@')) {
            true => "#",
            false => "@",
        };
        parts.join(separator)
    }

    /// Whether JumpServer shows its menu to whoever logs in like this, instead of going on to an
    /// asset. This is how it takes the name apart (KoKo, `ParseDirectUserFormat`).
    pub(crate) fn leads_to_a_menu(login_name: &str) -> bool {
        !['@', '#']
            .into_iter()
            .any(|separator| (3..=4).contains(&login_name.split(separator).count()))
    }

    pub fn display_address(&self) -> String {
        if self.protocol == HostProtocol::Rdp {
            let base = if self.port == 3389 {
                format!("rdp://{}@{}", self.user, self.host)
            } else {
                format!("rdp://{}@{}:{}", self.user, self.host, self.port)
            };
            return if let Some(jump) = self
                .proxy_jump
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                format!("{base} (经由 {jump})")
            } else {
                base
            };
        }
        if self.bastion_mode == BastionMode::JumpServerDirect
            && let Some(asset) = self
                .target_asset
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            return format!("JMS → {asset} ({}:{})", self.host, self.port);
        }
        if self.port == 22 {
            format!("{}@{}", self.user, self.host)
        } else {
            format!("{}@{}:{}", self.user, self.host, self.port)
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct SavedHostsFile {
    #[serde(default)]
    groups: Vec<SshHostGroup>,
    #[serde(default)]
    hosts: Vec<SshHostProfile>,
    /// Persisted favorite host IDs (also preserves stars on `~/.ssh/config` imported hosts).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    favorite_ids: Vec<String>,
}

/// Exportable plain JSON bundle for SSH hosts & groups (omits secrets; use `export_encrypted_backup` for full migration).
#[derive(Clone, Debug, Serialize, Deserialize)]
struct ExportBundle {
    #[serde(default = "export_version")]
    version: u32,
    #[serde(default)]
    groups: Vec<SshHostGroup>,
    #[serde(default)]
    hosts: Vec<SshHostProfile>,
}

fn export_version() -> u32 {
    2
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImportSummary {
    pub added: usize,
    pub updated: usize,
}

/// Manages saved SSH profiles & groups (TOML) merged with imported `~/.ssh/config` hosts
/// and local AES-256-GCM encrypted vault password/TOTP storage.
#[derive(Clone)]
pub struct SshHostStore {
    config_path: PathBuf,
    groups: Vec<SshHostGroup>,
    saved: Vec<SshHostProfile>,
    imported: Vec<SshHostProfile>,
    favorite_ids: HashSet<String>,
}

impl SshHostStore {
    pub fn load_default() -> Self {
        let config_path = dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("my-terminal")
            .join("ssh_hosts.toml");
        let ssh_config_path = dirs::home_dir().map(|h| h.join(".ssh").join("config"));
        Self::load(config_path, ssh_config_path)
    }

    pub fn load(config_path: PathBuf, ssh_config_path: Option<PathBuf>) -> Self {
        let file = term_core::load_config(&config_path, "SSH 主机列表", |s| {
            toml::from_str::<SavedHostsFile>(s).ok()
        })
        .unwrap_or_default();

        let mut groups = if file.groups.is_empty() {
            SshHostGroup::defaults()
        } else {
            let mut migrated = Vec::with_capacity(file.groups.len());
            for mut g in file.groups {
                g.name = normalize_group_path(&g.name);
                if !migrated.iter().any(|x: &SshHostGroup| x.name == g.name) {
                    migrated.push(g);
                }
            }
            migrated
        };

        let mut favorite_ids: HashSet<String> = file.favorite_ids.into_iter().collect();
        let mut saved = file.hosts;
        for h in &mut saved {
            h.group = normalize_group_path(&h.group);
            if h.favorite {
                favorite_ids.insert(h.id.clone());
            } else if favorite_ids.contains(&h.id) {
                h.favorite = true;
            }
            if !groups.iter().any(|g| g.name == h.group) {
                groups.push(SshHostGroup::new(h.group.clone(), "#268bd2", false));
            }
        }

        let mut imported = ssh_config_path
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map(|content| parse_ssh_config(&content))
            .unwrap_or_default();
        for h in &mut imported {
            h.favorite = favorite_ids.contains(&h.id);
        }

        let mut store = Self {
            config_path,
            groups,
            saved,
            imported,
            favorite_ids,
        };
        let existing_paths: Vec<(String, String, bool)> = store
            .groups
            .iter()
            .map(|g| (g.name.clone(), g.color_hex.clone(), g.is_production))
            .collect();
        for (path, color, is_prod) in existing_paths {
            store.ensure_group_ancestors(&path, &color, is_prod);
        }
        store.sort_groups_hierarchically();
        store
    }

    fn ensure_group_ancestors(
        &mut self,
        full_path: &str,
        fallback_color: &str,
        fallback_prod: bool,
    ) {
        let parts: Vec<&str> = full_path.split('/').collect();
        for i in 1..parts.len() {
            let ancestor = parts[..i].join("/");
            if !self.groups.iter().any(|g| g.name == ancestor) {
                self.groups
                    .push(SshHostGroup::new(ancestor, fallback_color, fallback_prod));
            }
        }
    }

    fn sort_groups_hierarchically(&mut self) {
        let mut ordered = Vec::with_capacity(self.groups.len());
        let mut remaining = std::mem::take(&mut self.groups);
        // Preserve original top-level order (with 默认分组 first) while placing every subgroup
        // immediately beneath its parent recursively!
        fn push_tree(
            parent: Option<&str>,
            remaining: &mut Vec<SshHostGroup>,
            out: &mut Vec<SshHostGroup>,
        ) {
            let mut children = Vec::new();
            let mut i = 0;
            while i < remaining.len() {
                if remaining[i].parent_path() == parent {
                    children.push(remaining.remove(i));
                } else {
                    i += 1;
                }
            }
            for child in children {
                let path = child.name.clone();
                out.push(child);
                push_tree(Some(&path), remaining, out);
            }
        }
        push_tree(None, &mut remaining, &mut ordered);
        // Append any orphan groups (shouldn't happen after ensure_group_ancestors)
        ordered.extend(remaining);
        self.groups = ordered;
    }

    pub fn reload_ssh_config(&mut self) {
        if let Some(p) = dirs::home_dir().map(|h| h.join(".ssh").join("config"))
            && let Ok(content) = std::fs::read_to_string(p)
        {
            self.imported = parse_ssh_config(&content);
            for h in &mut self.imported {
                h.favorite = self.favorite_ids.contains(&h.id);
            }
        }
    }

    pub fn is_favorite(&self, host_id: &str) -> bool {
        self.favorite_ids.contains(host_id)
    }

    /// Toggle whether `host_id` (saved or imported from `~/.ssh/config`) is starred in Favorites,
    /// persisting immediately to `ssh_hosts.toml`. Returns the new favorite state.
    pub fn toggle_favorite(&mut self, host_id: &str) -> Result<bool> {
        let now_fav = if self.favorite_ids.remove(host_id) {
            false
        } else {
            self.favorite_ids.insert(host_id.to_string());
            true
        };
        if let Some(host) = self.saved.iter_mut().find(|h| h.id == host_id) {
            host.favorite = now_fav;
        }
        if let Some(host) = self.imported.iter_mut().find(|h| h.id == host_id) {
            host.favorite = now_fav;
        }
        self.save()?;
        Ok(now_fav)
    }

    pub fn groups(&self) -> &[SshHostGroup] {
        &self.groups
    }

    /// Groups to render in host trees: every stored group plus the virtual [`SSH_CONFIG_GROUP`]
    /// when OpenSSH hosts were imported, since those belong to no stored group.
    pub fn tree_groups(&self) -> Vec<SshHostGroup> {
        let mut groups = self.groups.clone();
        if !self.imported.is_empty() && !groups.iter().any(|g| g.name == SSH_CONFIG_GROUP) {
            groups.push(SshHostGroup {
                id: "group-ssh-config".into(),
                name: SSH_CONFIG_GROUP.into(),
                color_hex: "#2aa198".into(),
                is_production: false,
                description: "自动导入自 OpenSSH 配置".into(),
            });
        }
        groups
    }

    pub fn group_by_name(&self, name: &str) -> Option<&SshHostGroup> {
        self.groups.iter().find(|g| g.name == name)
    }

    /// Returns true if the host belongs to a group (or any ancestor group) marked as
    /// `is_production`, or has a `"prod"` / `"生产"` segment/tag.
    pub fn is_host_production(&self, profile: &SshHostProfile) -> bool {
        if self
            .groups
            .iter()
            .any(|g| g.is_production && group_matches_tree(&profile.group, &g.name))
        {
            return true;
        }
        let g = profile.group.to_lowercase();
        if g.contains("生产") || g.split('/').any(|seg| seg == "prod" || seg == "production") {
            return true;
        }
        profile
            .tags
            .iter()
            .any(|t| t.eq_ignore_ascii_case("prod") || t.contains("生产"))
    }

    pub fn upsert_group(&mut self, mut group: SshHostGroup) -> Result<()> {
        let normalized = normalize_group_path(&group.name);
        if normalized.is_empty() {
            anyhow::bail!("分组名称不能为空");
        }
        group.name = normalized.clone();
        // Inherit production flag if an ancestor group is already marked as production
        if let Some(parent) = group.parent_path()
            && self
                .groups
                .iter()
                .any(|g| g.is_production && group_matches_tree(parent, &g.name))
        {
            group.is_production = true;
        }
        self.ensure_group_ancestors(&normalized, &group.color_hex, false);

        if let Some(existing) = self
            .groups
            .iter_mut()
            .find(|g| g.id == group.id || g.name == normalized)
        {
            let old_name = existing.name.clone();
            let new_name = group.name.clone();
            *existing = group;
            if old_name != new_name {
                let old_prefix = format!("{old_name}/");
                for g in &mut self.groups {
                    if let Some(rest) = g.name.strip_prefix(&old_prefix) {
                        g.name = format!("{new_name}/{rest}");
                    }
                }
                for h in &mut self.saved {
                    if h.group == old_name {
                        h.group = new_name.clone();
                    } else if let Some(rest) = h.group.strip_prefix(&old_prefix) {
                        h.group = format!("{new_name}/{rest}");
                    }
                }
            }
        } else {
            self.groups.push(group);
        }
        self.sort_groups_hierarchically();
        self.save()
    }

    /// Removes hosts by their ids with the passwords saved for them, and groups by their names with
    /// the groups below them. Other hosts in there go up to the next group that stays. Returns how
    /// many hosts were removed.
    pub fn remove(&mut self, hosts: &HashSet<String>, groups: &HashSet<String>) -> Result<usize> {
        let rest = default_group_name();
        let goes = |name: &str| {
            let mut gone = groups.iter().filter(|group| **group != rest);
            gone.any(|group| group_matches_tree(name, group))
        };
        let before = (self.saved.len(), self.groups.len());
        self.saved.retain(|host| !hosts.contains(&host.id));
        self.favorite_ids.retain(|id| !hosts.contains(id));
        self.groups.retain(|group| !goes(&group.name));
        let removed = before.0 - self.saved.len();
        if removed == 0 && before.1 == self.groups.len() {
            return Ok(0);
        }
        for host in self.saved.iter_mut().filter(|host| goes(&host.group)) {
            let above = |name: &str| Some(name.rsplit_once('/')?.0.to_string());
            let mut groups = std::iter::successors(above(&host.group), |name| above(name));
            host.group = groups.find(|name| !goes(name)).unwrap_or(rest.clone());
        }
        self.save()?;
        let _ = crate::vault::forget_hosts(hosts);
        Ok(removed)
    }

    pub fn saved_hosts(&self) -> &[SshHostProfile] {
        &self.saved
    }

    pub fn config_hosts(&self) -> &[SshHostProfile] {
        &self.imported
    }

    /// Return merged list: user-saved hosts first, then non-duplicate `~/.ssh/config` hosts.
    pub fn all_hosts(&self) -> Vec<SshHostProfile> {
        let mut out = self.saved.clone();
        let saved_names: HashMap<&str, ()> =
            self.saved.iter().map(|h| (h.name.as_str(), ())).collect();
        for imp in &self.imported {
            if !saved_names.contains_key(imp.name.as_str()) {
                out.push(imp.clone());
            }
        }
        out
    }

    /// Returns all hosts in `group_name` AND any nested subgroup beneath it.
    pub fn hosts_in_group(&self, group_name: &str) -> Vec<SshHostProfile> {
        self.all_hosts()
            .into_iter()
            .filter(|h| group_matches_tree(&h.group, group_name))
            .collect()
    }

    pub fn find_by_name_or_id(&self, needle: &str) -> Option<SshHostProfile> {
        self.all_hosts()
            .into_iter()
            .find(|h| h.id == needle || h.name == needle)
    }

    pub fn search(&self, query: &str) -> Vec<SshHostProfile> {
        let q = query.trim().to_lowercase();
        let all = self.all_hosts();
        if q.is_empty() {
            return all;
        }
        all.into_iter()
            .filter(|h| {
                h.name.to_lowercase().contains(&q)
                    || h.host.to_lowercase().contains(&q)
                    || h.user.to_lowercase().contains(&q)
                    || h.group.to_lowercase().contains(&q)
                    || h.target_asset
                        .as_deref()
                        .is_some_and(|a| a.to_lowercase().contains(&q))
                    || h.tags.iter().any(|t| t.to_lowercase().contains(&q))
            })
            .collect()
    }

    pub fn upsert(&mut self, mut profile: SshHostProfile) -> Result<()> {
        profile.from_ssh_config = false;
        profile.group = normalize_group_path(&profile.group);
        if !self.groups.iter().any(|g| g.name == profile.group) {
            let inherit_prod = self
                .groups
                .iter()
                .any(|g| g.is_production && group_matches_tree(&profile.group, &g.name));
            self.ensure_group_ancestors(&profile.group, "#268bd2", false);
            self.groups.push(SshHostGroup::new(
                profile.group.clone(),
                "#268bd2",
                inherit_prod,
            ));
            self.sort_groups_hierarchically();
        }
        if profile.favorite {
            self.favorite_ids.insert(profile.id.clone());
        } else {
            self.favorite_ids.remove(&profile.id);
        }
        if let Some(existing) = self.saved.iter_mut().find(|h| h.id == profile.id) {
            *existing = profile;
        } else {
            self.saved.push(profile);
        }
        self.save()
    }

    pub fn save(&self) -> Result<()> {
        let mut favorite_ids: Vec<String> = self.favorite_ids.iter().cloned().collect();
        favorite_ids.sort();
        let body = toml::to_string_pretty(&SavedHostsFile {
            groups: self.groups.clone(),
            hosts: self.saved.clone(),
            favorite_ids,
        })?;
        term_core::save_config(&self.config_path, &body, false)?;
        Ok(())
    }

    /// Export all managed SSH groups & hosts as pretty JSON (v2).
    pub fn export_json(&self) -> Result<String> {
        let bundle = ExportBundle {
            version: 2,
            groups: self.groups.clone(),
            hosts: self.all_hosts(),
        };
        Ok(serde_json::to_string_pretty(&bundle)?)
    }

    /// Export all managed SSH hosts as standard OpenSSH `config` format.
    pub fn export_ssh_config(&self) -> String {
        let mut out = String::from("# Exported by Tact\n\n");
        for h in self.all_hosts() {
            let alias = h.name.replace(' ', "_");
            out.push_str(&format!("Host {alias}\n"));
            out.push_str(&format!("    HostName {}\n", h.host));
            out.push_str(&format!("    User {}\n", h.effective_ssh_user()));
            if h.port != 22 {
                out.push_str(&format!("    Port {}\n", h.port));
            }
            if let Some(key) = &h.identity_file
                && !key.trim().is_empty()
            {
                out.push_str(&format!("    IdentityFile {}\n", key.trim()));
            }
            if h.forward_agent {
                out.push_str("    ForwardAgent yes\n");
            }
            if let Some(jump) = &h.proxy_jump
                && !jump.trim().is_empty()
            {
                out.push_str(&format!("    ProxyJump {}\n", jump.trim()));
            }
            if h.keepalive_secs > 0 {
                out.push_str(&format!("    ServerAliveInterval {}\n", h.keepalive_secs));
                out.push_str("    ServerAliveCountMax 6\n");
            }
            for rule in &h.port_forwards {
                match rule.kind {
                    ForwardKind::Local => out.push_str(&format!(
                        "    LocalForward {}:{} {}:{}\n",
                        rule.bind_host, rule.bind_port, rule.target_host, rule.target_port
                    )),
                    ForwardKind::Remote => out.push_str(&format!(
                        "    RemoteForward {}:{} {}:{}\n",
                        rule.bind_host, rule.bind_port, rule.target_host, rule.target_port
                    )),
                    ForwardKind::DynamicSocks5 => out.push_str(&format!(
                        "    DynamicForward {}:{}\n",
                        rule.bind_host, rule.bind_port
                    )),
                }
            }
            out.push('\n');
        }
        out
    }

    /// Import hosts & groups from a JSON bundle, JSON array, TOML hosts file, OpenSSH `config`,
    /// or Microsoft / JumpServer `.rdp` file!
    pub fn import_from_file(&mut self, path: &Path) -> Result<ImportSummary> {
        let raw = std::fs::read_to_string(path)?;
        if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("rdp"))
        {
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("RDP 主机");
            let prof = parse_rdp_file(&raw, stem)?;
            self.upsert(prof)?;
            return Ok(ImportSummary {
                added: 1,
                updated: 0,
            });
        }
        self.import_from_str(&raw)
    }

    pub fn import_from_str(&mut self, raw: &str) -> Result<ImportSummary> {
        let trimmed = raw.trim();
        let (parsed_groups, parsed_hosts): (Vec<SshHostGroup>, Vec<SshHostProfile>) =
            if trimmed.starts_with('{') {
                serde_json::from_str::<ExportBundle>(trimmed)
                    .map(|b| (b.groups, b.hosts))
                    .or_else(|_| {
                        serde_json::from_str::<SavedHostsFile>(trimmed).map(|f| (f.groups, f.hosts))
                    })?
            } else if trimmed.starts_with('[') {
                (
                    Vec::new(),
                    serde_json::from_str::<Vec<SshHostProfile>>(trimmed)?,
                )
            } else if trimmed.contains("[[hosts]]") {
                let f = toml::from_str::<SavedHostsFile>(trimmed)?;
                (f.groups, f.hosts)
            } else {
                (Vec::new(), parse_ssh_config(trimmed))
            };

        for g in parsed_groups {
            if !g.name.trim().is_empty() && !self.groups.iter().any(|ex| ex.name == g.name) {
                self.groups.push(g);
            }
        }

        let mut summary = ImportSummary::default();
        for mut host in parsed_hosts {
            if host.host.trim().is_empty() {
                continue;
            }
            host.from_ssh_config = false;
            if host.id.is_empty() || host.id.starts_with("ssh-config:") {
                host.id = Uuid::new_v4().to_string();
            }
            if host.group.is_empty() || host.group == SSH_CONFIG_GROUP || host.group == "Default" {
                host.group = "导入主机".into();
            }
            if !self.groups.iter().any(|g| g.name == host.group) {
                self.groups
                    .push(SshHostGroup::new(host.group.clone(), "#268bd2", false));
            }
            if let Some(existing) = self.saved.iter_mut().find(|h| {
                h.name.eq_ignore_ascii_case(&host.name)
                    || (h.host == host.host && h.user == host.user && h.port == host.port)
            }) {
                let keep_id = existing.id.clone();
                let keep_fav = existing.favorite || host.favorite;
                *existing = host;
                existing.id = keep_id.clone();
                existing.favorite = keep_fav;
                if keep_fav {
                    self.favorite_ids.insert(keep_id);
                }
                summary.updated += 1;
            } else {
                if host.favorite {
                    self.favorite_ids.insert(host.id.clone());
                }
                self.saved.push(host);
                summary.added += 1;
            }
        }
        self.save()?;
        Ok(summary)
    }

    /// Export ALL managed hosts, groups, passwords, and TOTP secrets into a single
    /// portable AES-256-GCM encrypted backup JSON protected by `passphrase`.
    pub fn export_encrypted_backup(&self, passphrase: &str) -> Result<String> {
        let vault_data = crate::vault::vault_snapshot_payload()?;
        let mut passwords = std::collections::BTreeMap::new();
        let mut totp_secrets = std::collections::BTreeMap::new();
        for h in &self.saved {
            if let Some(pw) = vault_data.passwords.get(&h.id) {
                passwords.insert(h.id.clone(), pw.clone());
            }
            if let Some(totp) = vault_data.totp_secrets.get(&h.id) {
                totp_secrets.insert(h.id.clone(), totp.clone());
            }
        }
        let payload = crate::vault::BackupPayload {
            groups: self.groups.clone(),
            hosts: self.saved.clone(),
            passwords,
            totp_secrets,
            key_passphrases: vault_data.key_passphrases,
        };
        crate::vault::encrypt_backup_payload(&payload, passphrase)
    }

    /// Import an AES-256-GCM encrypted backup bundle, restoring groups, hosts,
    /// AND remapping + saving all passwords and TOTP secrets directly into the local vault!
    pub fn import_encrypted_backup(
        &mut self,
        raw: &str,
        passphrase: &str,
    ) -> Result<crate::vault::EncryptedImportSummary> {
        let payload = crate::vault::decrypt_backup_payload(raw, passphrase)?;

        for g in payload.groups {
            if !g.name.trim().is_empty() && !self.groups.iter().any(|ex| ex.name == g.name) {
                self.groups.push(g);
            }
        }

        let mut summary = crate::vault::EncryptedImportSummary::default();
        let mut remapped_passwords = std::collections::BTreeMap::new();
        let mut remapped_totps = std::collections::BTreeMap::new();

        for mut host in payload.hosts {
            if host.host.trim().is_empty() {
                continue;
            }
            let old_id = host.id.clone();
            host.from_ssh_config = false;
            if host.id.is_empty() || host.id.starts_with("ssh-config:") {
                host.id = Uuid::new_v4().to_string();
            }
            if host.group.is_empty() || host.group == SSH_CONFIG_GROUP || host.group == "Default" {
                host.group = "导入主机".into();
            }
            if !self.groups.iter().any(|g| g.name == host.group) {
                self.groups
                    .push(SshHostGroup::new(host.group.clone(), "#268bd2", false));
            }
            let final_id = if let Some(existing) = self.saved.iter_mut().find(|h| {
                h.name.eq_ignore_ascii_case(&host.name)
                    || (h.host == host.host && h.user == host.user && h.port == host.port)
            }) {
                let keep_id = existing.id.clone();
                let keep_fav = existing.favorite || host.favorite;
                *existing = host;
                existing.id = keep_id.clone();
                existing.favorite = keep_fav;
                if keep_fav {
                    self.favorite_ids.insert(keep_id.clone());
                }
                summary.updated += 1;
                keep_id
            } else {
                let id = host.id.clone();
                if host.favorite {
                    self.favorite_ids.insert(id.clone());
                }
                self.saved.push(host);
                summary.added += 1;
                id
            };

            if let Some(pw) = payload.passwords.get(&old_id) {
                remapped_passwords.insert(final_id.clone(), pw.clone());
            }
            if let Some(totp) = payload.totp_secrets.get(&old_id) {
                remapped_totps.insert(final_id, totp.clone());
            }
        }

        self.save()?;
        summary.secrets_restored = crate::vault::merge_restored_secrets(
            remapped_passwords,
            remapped_totps,
            payload.key_passphrases,
        )?;
        Ok(summary)
    }

    /// Pairs `(alias, "user@host:port · group")` for completion suggestions on `ssh <host>`.
    pub fn completion_pairs(&self) -> Vec<(String, String)> {
        self.all_hosts()
            .into_iter()
            .map(|h| {
                let detail = if h.group.is_empty() {
                    h.display_address()
                } else {
                    format!("{} · {}", h.display_address(), h.group)
                };
                (h.name, detail)
            })
            .collect()
    }
}

/// Parse OpenSSH `~/.ssh/config` syntax into [`SshHostProfile`] entries.
pub fn parse_ssh_config(content: &str) -> Vec<SshHostProfile> {
    let mut profiles = Vec::new();
    let mut current: Option<SshHostProfile> = None;

    for raw_line in content.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.splitn(2, |c: char| c.is_whitespace() || c == '=');
        let Some(key) = parts.next() else {
            continue;
        };
        let val = parts
            .next()
            .unwrap_or("")
            .trim()
            .trim_start_matches('=')
            .trim()
            .trim_matches('"');

        if key.eq_ignore_ascii_case("Host") {
            if let Some(prev) = current.take() {
                profiles.push(prev);
            }
            let alias = val
                .split_whitespace()
                .find(|tok| !tok.contains('*') && !tok.contains('?') && !tok.starts_with('!'));
            if let Some(alias) = alias {
                let mut p = SshHostProfile::new(alias, alias, default_user());
                p.id = format!("ssh-config:{alias}");
                p.group = SSH_CONFIG_GROUP.into();
                p.from_ssh_config = true;
                p.color_hex = "#2aa198".into();
                current = Some(p);
            }
            continue;
        }

        let Some(prof) = current.as_mut() else {
            continue;
        };

        if key.eq_ignore_ascii_case("HostName") {
            prof.host = val.to_string();
        } else if key.eq_ignore_ascii_case("User") {
            prof.user = val.to_string();
        } else if key.eq_ignore_ascii_case("Port") {
            if let Ok(port) = val.parse::<u16>() {
                prof.port = port;
            }
        } else if key.eq_ignore_ascii_case("IdentityFile") {
            prof.identity_file = Some(expand_tilde_str(val));
            prof.auth = SshAuthMethod::PrivateKey;
        } else if key.eq_ignore_ascii_case("ForwardAgent") {
            prof.forward_agent = val.eq_ignore_ascii_case("yes") || val == "1";
        } else if key.eq_ignore_ascii_case("ProxyJump") && !val.eq_ignore_ascii_case("none") {
            prof.proxy_jump = Some(val.to_string());
            prof.bastion_mode = BastionMode::ProxyJumpChain;
        } else if key.eq_ignore_ascii_case("ServerAliveInterval")
            && let Ok(secs) = val.parse::<u16>()
        {
            prof.keepalive_secs = secs;
        } else if key.eq_ignore_ascii_case("LocalForward") {
            if let Some(rule) = parse_ssh_config_forward(ForwardKind::Local, val) {
                prof.port_forwards.push(rule);
            }
        } else if key.eq_ignore_ascii_case("RemoteForward") {
            if let Some(rule) = parse_ssh_config_forward(ForwardKind::Remote, val) {
                prof.port_forwards.push(rule);
            }
        } else if key.eq_ignore_ascii_case("DynamicForward")
            && let Some((bind_host, bind_port)) = parse_bind_host_port(val)
        {
            prof.port_forwards.push(PortForwardRule {
                id: format!("cfg-dyn-{bind_host}-{bind_port}"),
                name: format!("SOCKS5 :{bind_port}"),
                kind: ForwardKind::DynamicSocks5,
                bind_host,
                bind_port,
                target_host: "127.0.0.1".into(),
                target_port: 0,
                auto_start: false,
                keep_alive: false,
            });
        }
    }

    if let Some(last) = current {
        profiles.push(last);
    }
    profiles
}

fn parse_bind_host_port(spec: &str) -> Option<(String, u16)> {
    let trimmed = spec.trim();
    if let Ok(port) = trimmed.parse::<u16>() {
        return Some(("127.0.0.1".into(), port));
    }
    let (host, port_str) = trimmed.rsplit_once(':')?;
    let host = host.trim_matches(['[', ']']);
    let bind_host = if host.is_empty() || host == "*" {
        "0.0.0.0".into()
    } else {
        host.to_string()
    };
    Some((bind_host, port_str.parse::<u16>().ok()?))
}

fn parse_ssh_config_forward(kind: ForwardKind, val: &str) -> Option<PortForwardRule> {
    let mut parts = val.split_whitespace();
    let (bind_host, bind_port) = parse_bind_host_port(parts.next()?)?;
    let (target_host, target_port) = parse_bind_host_port(parts.next()?)?;
    Some(PortForwardRule {
        id: format!("cfg-{:?}-{bind_port}-{target_port}", kind).to_lowercase(),
        name: format!("{} :{bind_port}", kind.flag()),
        kind,
        bind_host,
        bind_port,
        target_host,
        target_port,
        auto_start: false,
        keep_alive: false,
    })
}

pub fn expand_tilde_str(path: &str) -> String {
    let is_slash = |c: char| std::path::is_separator(c);
    if let Some(rest) = path
        .strip_prefix('~')
        .and_then(|rest| rest.strip_prefix(is_slash))
        && let Some(home) = dirs::home_dir()
    {
        return home.join(rest).to_string_lossy().to_string();
    }
    path.to_string()
}

pub fn expand_tilde_path(path: &str) -> PathBuf {
    Path::new(&expand_tilde_str(path)).to_path_buf()
}

/// Store a host login password in the local AES-256-GCM encrypted vault (`~/.config/my-terminal/vault.json`).
pub fn store_secret(profile_id: &str, secret: &str) -> Result<()> {
    crate::vault::store_password(profile_id, secret)
}

/// Load a host login password from the local encrypted vault.
pub fn load_secret(profile_id: &str) -> Option<String> {
    crate::vault::load_password(profile_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggle_favorite_persists_for_saved_and_ssh_config_hosts() {
        let dir = std::env::temp_dir().join(format!("tact-fav-test-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let hosts_path = dir.join("ssh_hosts.toml");
        let ssh_cfg_path = dir.join("config");
        std::fs::write(
            &ssh_cfg_path,
            "Host prod-cfg\n    HostName 10.0.1.50\n    User ops\n",
        )
        .unwrap();

        let mut store = SshHostStore::load(hosts_path.clone(), Some(ssh_cfg_path.clone()));
        let saved = SshHostProfile::new("ECM-sz", "192.168.22.242", "root");
        let saved_id = saved.id.clone();
        store.upsert(saved).unwrap();

        let cfg_id = "ssh-config:prod-cfg";
        assert!(!store.is_favorite(&saved_id));
        assert!(!store.is_favorite(cfg_id));

        assert!(store.toggle_favorite(&saved_id).unwrap());
        assert!(store.toggle_favorite(cfg_id).unwrap());

        // Reload from disk and verify both saved and ~/.ssh/config favorites survived.
        let mut reloaded = SshHostStore::load(hosts_path.clone(), Some(ssh_cfg_path));
        assert!(reloaded.is_favorite(&saved_id));
        assert!(reloaded.is_favorite(cfg_id));
        let all = reloaded.all_hosts();
        assert!(all.iter().find(|h| h.id == saved_id).unwrap().favorite);
        assert!(all.iter().find(|h| h.id == cfg_id).unwrap().favorite);

        // Unstar saved host and verify it persists.
        assert!(!reloaded.toggle_favorite(&saved_id).unwrap());
        let reloaded2 = SshHostStore::load(hosts_path, None);
        assert!(!reloaded2.is_favorite(&saved_id));
        assert!(
            !reloaded2
                .saved_hosts()
                .iter()
                .find(|h| h.id == saved_id)
                .unwrap()
                .favorite
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
