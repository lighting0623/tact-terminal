use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::client::{SshConnectOptions, SshConnection};
use crate::login::LoginAsker;
use crate::profile::{HostProtocol, SshHostProfile, SshHostStore, load_secret};

/// RDP client configuration stored per host profile when `protocol == HostProtocol::Rdp`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RdpSettings {
    /// Optional Active Directory domain (e.g. `CORP`).
    pub domain: String,
    /// Desktop resolution (`0` = match display / full screen).
    pub width: u16,
    pub height: u16,
    pub fullscreen: bool,
    pub dynamic_resolution: bool,
    pub clipboard: bool,
    pub admin_session: bool,
    /// Optional local folder shared into Windows as a network drive (`drivestoredirect`).
    pub share_folder: Option<String>,
    /// Optional JumpServer / RemoteApp `loadbalanceinfo` or `alternate shell` parsed from `.rdp`.
    pub load_balance_info: Option<String>,
    pub gateway_hostname: Option<String>,
}

impl Default for RdpSettings {
    fn default() -> Self {
        Self {
            domain: String::new(),
            width: 1920,
            height: 1080,
            fullscreen: false,
            dynamic_resolution: true,
            clipboard: true,
            admin_session: false,
            share_folder: None,
            load_balance_info: None,
            gateway_hostname: None,
        }
    }
}

impl RdpSettings {
    pub const PRESET_RESOLUTIONS: [(u16, u16, &'static str); 4] = [
        (0, 0, "全屏自适应"),
        (2560, 1440, "2560×1440"),
        (1920, 1080, "1920×1080"),
        (1440, 900, "1440×900"),
    ];

    pub fn resolution_label(&self) -> String {
        if self.fullscreen || self.width == 0 || self.height == 0 {
            "全屏自适应".into()
        } else {
            format!("{}×{}", self.width, self.height)
        }
    }
}

/// Detected native RDP application installed on macOS or Windows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MacRdpClient {
    #[cfg(windows)]
    WindowsMstsc,
    WindowsApp(PathBuf),
    MicrosoftRemoteDesktop(PathBuf),
    FreeRdp(PathBuf),
    SystemDefault,
}

impl MacRdpClient {
    pub fn detect() -> Self {
        #[cfg(windows)]
        {
            Self::WindowsMstsc
        }
        #[cfg(not(windows))]
        {
            let win_app = PathBuf::from("/Applications/Windows App.app");
            if win_app.exists() {
                return Self::WindowsApp(win_app);
            }
            let legacy_mrd = PathBuf::from("/Applications/Microsoft Remote Desktop.app");
            if legacy_mrd.exists() {
                return Self::MicrosoftRemoteDesktop(legacy_mrd);
            }
            for bin in [
                "/opt/homebrew/bin/sdl-freerdp3",
                "/opt/homebrew/bin/sdl-freerdp",
                "/opt/homebrew/bin/xfreerdp",
                "/usr/local/bin/sdl-freerdp",
            ] {
                let p = PathBuf::from(bin);
                if p.exists() {
                    return Self::FreeRdp(p);
                }
            }
            Self::SystemDefault
        }
    }

    pub fn display_name(&self) -> &'static str {
        match self {
            #[cfg(windows)]
            Self::WindowsMstsc => "Windows 远程桌面 (mstsc.exe)",
            Self::WindowsApp(_) => "Windows App（微软官方）",
            Self::MicrosoftRemoteDesktop(_) => "Microsoft Remote Desktop",
            Self::FreeRdp(_) => "FreeRDP",
            Self::SystemDefault => "系统默认 .rdp 客户端",
        }
    }
}

/// Generate a Microsoft standard `.rdp` file compatible with macOS **Windows App**,
/// Microsoft Remote Desktop, and JumpServer RDP assets.
pub fn generate_rdp_file(
    profile: &SshHostProfile,
    connect_host: &str,
    connect_port: u16,
) -> String {
    let rdp = &profile.rdp;
    let username = if rdp.domain.trim().is_empty() {
        profile.user.clone()
    } else {
        format!("{}\\{}", rdp.domain.trim(), profile.user)
    };
    let screen_mode = if rdp.fullscreen || rdp.width == 0 || rdp.height == 0 {
        2
    } else {
        1
    };

    let mut lines = vec![
        format!("full address:s:{connect_host}:{connect_port}"),
        format!("username:s:{username}"),
        format!("screen mode id:i:{screen_mode}"),
        "prompt for credentials:i:1".to_string(),
        "promptcredentialonce:i:1".to_string(),
        "authentication level:i:2".to_string(),
        "enablecredsspsupport:i:1".to_string(),
        format!("redirectclipboard:i:{}", if rdp.clipboard { 1 } else { 0 }),
        format!(
            "dynamic resolution:i:{}",
            if rdp.dynamic_resolution { 1 } else { 0 }
        ),
        "smart sizing:i:1".to_string(),
        "audiomode:i:0".to_string(),
        "compression:i:1".to_string(),
        "displayconnectionbar:i:1".to_string(),
    ];

    if screen_mode == 1 {
        lines.push(format!("desktopwidth:i:{}", rdp.width));
        lines.push(format!("desktopheight:i:{}", rdp.height));
    }
    if rdp.admin_session {
        lines.push("administrative session:i:1".to_string());
    }
    if let Some(folder) = rdp
        .share_folder
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        lines.push(format!("drivestoredirect:s:{folder}"));
    }
    if let Some(lb) = rdp
        .load_balance_info
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        lines.push(format!("loadbalanceinfo:s:{lb}"));
    }
    if let Some(gw) = rdp
        .gateway_hostname
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        lines.push(format!("gatewayhostname:s:{gw}"));
        lines.push("gatewayusagemethod:i:1".to_string());
    }

    lines.join("\r\n") + "\r\n"
}

/// Parse a standard Microsoft or JumpServer-exported `.rdp` file into an [`SshHostProfile`]
/// with `protocol = HostProtocol::Rdp`.
pub fn parse_rdp_file(content: &str, default_name: &str) -> Result<SshHostProfile> {
    let mut full_address = String::new();
    let mut username = String::new();
    let mut domain = String::new();
    let mut rdp = RdpSettings::default();

    for raw_line in content.lines() {
        let line = raw_line.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.splitn(3, ':');
        let Some(key) = parts.next().map(|s| s.trim().to_ascii_lowercase()) else {
            continue;
        };
        let _kind = parts.next();
        let val = parts.next().unwrap_or("").trim();

        match key.as_str() {
            "full address" => full_address = val.to_string(),
            "username" => {
                if let Some((d, u)) = val.split_once('\\') {
                    domain = d.to_string();
                    username = u.to_string();
                } else {
                    username = val.to_string();
                }
            }
            "domain" => domain = val.to_string(),
            "desktopwidth" => {
                if let Ok(w) = val.parse::<u16>() {
                    rdp.width = w;
                }
            }
            "desktopheight" => {
                if let Ok(h) = val.parse::<u16>() {
                    rdp.height = h;
                }
            }
            "screen mode id" => {
                rdp.fullscreen = val == "2";
            }
            "redirectclipboard" => {
                rdp.clipboard = val != "0";
            }
            "dynamic resolution" => {
                rdp.dynamic_resolution = val != "0";
            }
            "administrative session" => {
                rdp.admin_session = val == "1";
            }
            "drivestoredirect" if !val.is_empty() => {
                rdp.share_folder = Some(val.to_string());
            }
            "loadbalanceinfo" if !val.is_empty() => {
                rdp.load_balance_info = Some(val.to_string());
            }
            "gatewayhostname" if !val.is_empty() => {
                rdp.gateway_hostname = Some(val.to_string());
            }
            _ => {}
        }
    }

    if full_address.is_empty() {
        bail!("无效的 .rdp 文件：缺少 full address 字段");
    }

    let (host, port) = if let Some((h, p)) = full_address.rsplit_once(':')
        && let Ok(parsed_port) = p.parse::<u16>()
    {
        (h.to_string(), parsed_port)
    } else {
        (full_address.clone(), 3389)
    };

    rdp.domain = domain;
    let user = if username.is_empty() {
        "Administrator".to_string()
    } else {
        username
    };
    let name = if default_name.trim().is_empty() {
        format!("RDP · {host}")
    } else {
        default_name.trim().to_string()
    };

    let mut profile = SshHostProfile::new(name, host, user);
    profile.protocol = HostProtocol::Rdp;
    profile.port = port;
    profile.rdp = rdp;
    profile.group = "Windows / RDP".into();
    profile.color_hex = "#268bd2".into();
    profile.auto_warpify = false;
    Ok(profile)
}

/// Active RDP session tracked by the workspace (holding any live SSH bastion tunnel open
/// until the user clicks Disconnect in the terminal UI).
pub struct ActiveRdpSession {
    pub id: Uuid,
    pub profile: SshHostProfile,
    pub via_bastion: Option<String>,
    pub local_endpoint: String,
    pub rdp_file_path: PathBuf,
    pub client_name: String,
    pub started_at: DateTime<Local>,
    pub active_conns: Arc<AtomicUsize>,
    pub bytes_tx: Arc<AtomicU64>,
    pub bytes_rx: Arc<AtomicU64>,
    tunnel_conn: Option<Arc<SshConnection>>,
    tunnel_task: Option<JoinHandle<()>>,
}

impl ActiveRdpSession {
    /// Launch an RDP connection:
    /// 1. If `profile.proxy_jump` is set, establish an authenticated SSH tunnel to the bastion/jump
    ///    host and bind a local `127.0.0.1:<ephemeral>` TCP forwarder -> `profile.host:profile.port`.
    /// 2. Write a temporary `.rdp` file and open it seamlessly in macOS **Windows App** (or FreeRDP).
    pub async fn launch(
        profile: SshHostProfile,
        store: &SshHostStore,
        jump_password: Option<String>,
        asker: Option<LoginAsker>,
    ) -> Result<Self> {
        let id = Uuid::new_v4();
        let active_conns = Arc::new(AtomicUsize::new(0));
        let bytes_tx = Arc::new(AtomicU64::new(0));
        let bytes_rx = Arc::new(AtomicU64::new(0));

        let (connect_host, connect_port, via_bastion, tunnel_conn, tunnel_task) =
            if let Some(jump_spec) = profile
                .proxy_jump
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let jump_profile = store.find_by_name_or_id(jump_spec).unwrap_or_else(|| {
                    let (u, rest) = jump_spec
                        .split_once('@')
                        .map(|(u, r)| (u.to_string(), r))
                        .unwrap_or_else(|| {
                            (
                                std::env::var("USER").unwrap_or_else(|_| "root".into()),
                                jump_spec,
                            )
                        });
                    let (h, p) = rest
                        .rsplit_once(':')
                        .and_then(|(h, p)| p.parse::<u16>().ok().map(|port| (h.to_string(), port)))
                        .unwrap_or_else(|| (rest.to_string(), 22));
                    let mut jp = SshHostProfile::new(jump_spec, h, u);
                    jp.port = p;
                    jp
                });
                let jump_opts = SshConnectOptions {
                    profile: jump_profile.clone(),
                    password: jump_password,
                    totp_secret: None,
                    passphrase: None,
                    cols: 80,
                    rows: 24,
                    trust_on_first_use: true,
                    agent_socket: None,
                    forward_agent: false,
                    // It is another password than the one of the desktop.
                    asker: asker.map(LoginAsker::for_passwords_too),
                    start_in: None,
                };
                let conn = Arc::new(
                    SshConnection::connect_sidecar(jump_opts, store)
                        .await
                        .with_context(|| {
                            format!("无法连接 RDP 跳板机「{}」建立加密隧道", jump_profile.name)
                        })?,
                );
                let listener = TcpListener::bind("127.0.0.1:0")
                    .await
                    .context("无法绑定本地 RDP 隧道端口")?;
                let local_port = listener.local_addr()?.port();
                let target_host = profile.host.clone();
                let target_port = profile.port as u32;
                let conn_bg = Arc::clone(&conn);
                let conns_bg = Arc::clone(&active_conns);
                let tx_bg = Arc::clone(&bytes_tx);
                let rx_bg = Arc::clone(&bytes_rx);

                let task = tokio::spawn(async move {
                    loop {
                        let Ok((mut tcp, peer)) = listener.accept().await else {
                            break;
                        };
                        let c = Arc::clone(&conn_bg);
                        let th = target_host.clone();
                        let cc = Arc::clone(&conns_bg);
                        let tx = Arc::clone(&tx_bg);
                        let rx = Arc::clone(&rx_bg);
                        tokio::spawn(async move {
                            cc.fetch_add(1, Ordering::Relaxed);
                            if let Ok(channel) = c
                                .open_direct_tcpip(
                                    th,
                                    target_port,
                                    peer.ip().to_string(),
                                    peer.port() as u32,
                                )
                                .await
                            {
                                let mut ssh_stream = channel.into_stream();
                                if let Ok((to_ssh, from_ssh)) =
                                    tokio::io::copy_bidirectional(&mut tcp, &mut ssh_stream).await
                                {
                                    tx.fetch_add(to_ssh, Ordering::Relaxed);
                                    rx.fetch_add(from_ssh, Ordering::Relaxed);
                                }
                            }
                            cc.fetch_sub(1, Ordering::Relaxed);
                        });
                    }
                });

                (
                    "127.0.0.1".to_string(),
                    local_port,
                    Some(jump_profile.name),
                    Some(conn),
                    Some(task),
                )
            } else {
                (profile.host.clone(), profile.port, None, None, None)
            };

        let rdp_dir = dirs::cache_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join("my-terminal")
            .join("rdp");
        std::fs::create_dir_all(&rdp_dir)?;
        let safe_name: String = profile
            .name
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let rdp_file_path = rdp_dir.join(format!("{safe_name}_{}.rdp", &id.to_string()[..8]));
        let rdp_body = generate_rdp_file(&profile, &connect_host, connect_port);
        std::fs::write(&rdp_file_path, rdp_body)?;

        let client = MacRdpClient::detect();
        let client_name = client.display_name().to_string();
        open_rdp_client(
            &client,
            &rdp_file_path,
            &profile,
            &connect_host,
            connect_port,
        )?;

        Ok(Self {
            id,
            profile,
            via_bastion,
            local_endpoint: format!("{connect_host}:{connect_port}"),
            rdp_file_path,
            client_name,
            started_at: Local::now(),
            active_conns,
            bytes_tx,
            bytes_rx,
            tunnel_conn,
            tunnel_task,
        })
    }

    pub fn reopen_window(&self) -> Result<()> {
        let client = MacRdpClient::detect();
        let (h, p) = self
            .local_endpoint
            .rsplit_once(':')
            .and_then(|(h, p)| p.parse::<u16>().ok().map(|port| (h, port)))
            .unwrap_or((self.profile.host.as_str(), self.profile.port));
        open_rdp_client(&client, &self.rdp_file_path, &self.profile, h, p)
    }

    pub fn close(&mut self) {
        if let Some(task) = self.tunnel_task.take() {
            task.abort();
        }
        if let Some(conn) = self.tunnel_conn.take() {
            conn.close();
        }
        let _ = std::fs::remove_file(&self.rdp_file_path);
    }

    pub fn stats(&self) -> (usize, u64, u64) {
        (
            self.active_conns.load(Ordering::Relaxed),
            self.bytes_tx.load(Ordering::Relaxed),
            self.bytes_rx.load(Ordering::Relaxed),
        )
    }
}

impl Drop for ActiveRdpSession {
    fn drop(&mut self) {
        self.close();
    }
}

fn open_rdp_client(
    client: &MacRdpClient,
    rdp_file: &Path,
    profile: &SshHostProfile,
    host: &str,
    port: u16,
) -> Result<()> {
    match client {
        #[cfg(windows)]
        MacRdpClient::WindowsMstsc => {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            // Pre-register saved vault password into Windows Credential Manager for seamless sign-in.
            if let Some(pw) = load_secret(&profile.id) {
                let user = if profile.rdp.domain.trim().is_empty() {
                    profile.user.clone()
                } else {
                    format!("{}\\{}", profile.rdp.domain.trim(), profile.user)
                };
                let _ = Command::new("cmdkey")
                    .args([
                        &format!("/generic:TERMSRV/{host}"),
                        &format!("/user:{user}"),
                        &format!("/pass:{pw}"),
                    ])
                    .creation_flags(CREATE_NO_WINDOW)
                    .output();
            }
            Command::new("mstsc.exe")
                .arg(rdp_file)
                .spawn()
                .context("无法启动 Windows 原生远程桌面 (mstsc.exe)")?;
        }
        MacRdpClient::WindowsApp(app) | MacRdpClient::MicrosoftRemoteDesktop(app) => {
            Command::new("open")
                .arg("-a")
                .arg(app)
                .arg(rdp_file)
                .spawn()
                .with_context(|| format!("无法启动 {}", app.display()))?;
        }
        MacRdpClient::FreeRdp(bin) => {
            let mut cmd = Command::new(bin);
            cmd.arg(format!("/v:{host}:{port}"))
                .arg(format!("/u:{}", profile.user))
                .arg("/cert:ignore");
            if !profile.rdp.domain.trim().is_empty() {
                cmd.arg(format!("/d:{}", profile.rdp.domain.trim()));
            }
            if let Some(pw) = load_secret(&profile.id) {
                cmd.arg(format!("/p:{pw}"));
            }
            if profile.rdp.clipboard {
                cmd.arg("+clipboard");
            }
            if profile.rdp.dynamic_resolution {
                cmd.arg("/dynamic-resolution");
            }
            if profile.rdp.fullscreen || profile.rdp.width == 0 {
                cmd.arg("/f");
            } else {
                cmd.arg(format!(
                    "/size:{}x{}",
                    profile.rdp.width, profile.rdp.height
                ));
            }
            cmd.spawn()
                .with_context(|| format!("无法启动 FreeRDP ({})", bin.display()))?;
        }
        MacRdpClient::SystemDefault => {
            Command::new("open")
                .arg(rdp_file)
                .spawn()
                .context("无法打开 .rdp 文件（建议安装微软官方 Windows App）")?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rdp_generate_and_parse_roundtrip_works_for_jumpserver() {
        let jms_rdp = "\
full address:s:jms.corp.local:3389\r\n\
username:s:CORP\\administrator\r\n\
desktopwidth:i:2560\r\n\
desktopheight:i:1440\r\n\
screen mode id:i:1\r\n\
redirectclipboard:i:1\r\n\
administrative session:i:1\r\n\
loadbalanceinfo:s:tsv://MS Terminal Services Plugin.1.JumpServer\r\n";

        let parsed = parse_rdp_file(jms_rdp, "财务Windows主机").expect("parse rdp");
        assert_eq!(parsed.protocol, HostProtocol::Rdp);
        assert_eq!(parsed.host, "jms.corp.local");
        assert_eq!(parsed.port, 3389);
        assert_eq!(parsed.user, "administrator");
        assert_eq!(parsed.rdp.domain, "CORP");
        assert_eq!(parsed.rdp.width, 2560);
        assert_eq!(parsed.rdp.height, 1440);
        assert!(parsed.rdp.admin_session);
        assert!(parsed.rdp.load_balance_info.is_some());

        let generated = generate_rdp_file(&parsed, "127.0.0.1", 54321);
        assert!(generated.contains("full address:s:127.0.0.1:54321"));
        assert!(generated.contains("username:s:CORP\\administrator"));
        assert!(generated.contains("administrative session:i:1"));
        assert!(
            generated.contains("loadbalanceinfo:s:tsv://MS Terminal Services Plugin.1.JumpServer")
        );
    }
}
