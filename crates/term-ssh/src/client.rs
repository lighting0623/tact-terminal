use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use russh::ChannelMsg;
use russh::client::{self, Config, Handle};
use russh::keys::PublicKeyOrCertificate;
use russh::keys::known_hosts::{check_known_hosts, learn_known_hosts};
use russh_sftp::client::SftpSession;
use tokio::net::TcpStream;
use tokio::sync::mpsc;

use crate::agent::resolve_agent_socket;
use crate::login::{LoginAsker, LoginError, Watch, log_in, within};
use crate::profile::{SshHostProfile, SshHostStore};
use crate::sftp::SftpClient;
use crate::telemetry::{
    CpuDeltaState, RemoteMetrics, TELEMETRY_DETAIL_PROBE_CMD, TELEMETRY_PROBE_CMD,
    parse_telemetry_output,
};
use crate::tunnel::{RemoteForwardRegistry, TunnelManager};

#[derive(Clone, Debug)]
pub struct SshConnectOptions {
    pub profile: SshHostProfile,
    pub password: Option<String>,
    /// For the codes of the second step. `None` takes the saved one.
    pub totp_secret: Option<String>,
    pub passphrase: Option<String>,
    pub cols: u32,
    pub rows: u32,
    pub trust_on_first_use: bool,
    /// Optional custom SSH Agent Unix socket path (empty/None uses `SSH_AUTH_SOCK`).
    pub agent_socket: Option<String>,
    /// Whether to request SSH Agent Forwarding (`ForwardAgent` / `-A`) on this session.
    pub forward_agent: bool,
    /// Who answers what the server asks. `None` if nobody is there.
    pub asker: Option<LoginAsker>,
    /// The folder that a shell is in from its first prompt on, as long as it gets blocks and there is
    /// such a folder. `None` leaves it where it starts.
    pub start_in: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ExecOutput {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
}

enum ShellControl {
    Write(Vec<u8>),
    InstallHook,
    Resize(u32, u32),
    Close,
}

pub struct ClientHandler {
    host: String,
    port: u16,
    trust_on_first_use: bool,
    remote_forwards: Arc<RemoteForwardRegistry>,
    forward_agent: bool,
    agent_socket: Option<PathBuf>,
    is_jumpserver: Arc<AtomicBool>,
}

impl client::Handler for ClientHandler {
    type Error = anyhow::Error;

    /// The name of the server can only be read here, and before that nothing has been sent to it.
    async fn kex_done(
        &mut self,
        _shared_secret: Option<&[u8]>,
        _names: &russh::Names,
        session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        let name = String::from_utf8_lossy(session.remote_sshid()).to_lowercase();
        if name.contains("jumpserver") {
            self.is_jumpserver.store(true, Ordering::Relaxed);
        }
        Ok(())
    }

    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let owned_key: russh::keys::PublicKey;
        let pubkey = match server_public_key {
            PublicKeyOrCertificate::PublicKey { key, .. } => key,
            PublicKeyOrCertificate::Certificate(cert) => {
                owned_key = russh::keys::PublicKey::from(cert.public_key().clone());
                &owned_key
            }
        };

        match check_known_hosts(&self.host, self.port, pubkey) {
            Ok(true) => Ok(true),
            Ok(false) => {
                if self.trust_on_first_use {
                    let _ = learn_known_hosts(&self.host, self.port, pubkey);
                    Ok(true)
                } else {
                    Ok(false)
                }
            }
            Err(russh::keys::Error::KeyChanged { .. }) => {
                tracing::warn!(
                    host = %self.host,
                    port = self.port,
                    "SSH host key changed — rejecting connection"
                );
                let name = match self.port {
                    22 => self.host.clone(),
                    port => format!("[{}]:{port}", self.host),
                };
                bail!(
                    "服务器的身份和上次不一样，可能重装过，也可能是有人冒充。\
                     确认没问题的话，删掉 ~/.ssh/known_hosts 里 {name} 那一行再连"
                )
            }
            Err(_) => Ok(self.trust_on_first_use),
        }
    }

    async fn server_channel_open_forwarded_tcpip(
        &mut self,
        channel: russh::Channel<client::Msg>,
        _connected_address: &str,
        connected_port: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        reply.accept().await;
        if let Some(target) = self.remote_forwards.lookup(connected_port) {
            tokio::spawn(async move {
                target.active_conns.fetch_add(1, Ordering::Relaxed);
                let addr = format!("{}:{}", target.target_host, target.target_port);
                if let Ok(local_tcp) = TcpStream::connect(&addr).await
                    && let Ok(std_tcp) = local_tcp.into_std()
                {
                    crate::login::configure_keepalive_tcp(&std_tcp);
                    if let Ok(mut local_tcp) = TcpStream::from_std(std_tcp) {
                        let mut ssh_stream = channel.into_stream();
                        if let Ok((from_ssh, to_ssh)) =
                            tokio::io::copy_bidirectional(&mut ssh_stream, &mut local_tcp).await
                        {
                            target.bytes_rx.fetch_add(from_ssh, Ordering::Relaxed);
                            target.bytes_tx.fetch_add(to_ssh, Ordering::Relaxed);
                        }
                    }
                }
                target.active_conns.fetch_sub(1, Ordering::Relaxed);
            });
        }
        Ok(())
    }

    async fn server_channel_open_agent_forward(
        &mut self,
        channel: russh::Channel<client::Msg>,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        #[cfg(unix)]
        {
            if !self.forward_agent {
                reply
                    .reject(russh::ChannelOpenFailure::AdministrativelyProhibited)
                    .await;
                return Ok(());
            }
            let Some(sock) = self.agent_socket.clone() else {
                reply
                    .reject(russh::ChannelOpenFailure::AdministrativelyProhibited)
                    .await;
                return Ok(());
            };
            reply.accept().await;
            tokio::spawn(async move {
                match tokio::net::UnixStream::connect(&sock).await {
                    Ok(mut local_agent) => {
                        let mut ssh_stream = channel.into_stream();
                        let _ =
                            tokio::io::copy_bidirectional(&mut ssh_stream, &mut local_agent).await;
                    }
                    Err(err) => {
                        tracing::warn!(
                            socket = %sock.display(),
                            "SSH agent forward connect failed: {err}"
                        );
                    }
                }
            });
            Ok(())
        }
        #[cfg(windows)]
        {
            if !self.forward_agent {
                reply
                    .reject(russh::ChannelOpenFailure::AdministrativelyProhibited)
                    .await;
                return Ok(());
            }
            let Some(pipe) = self.agent_socket.clone() else {
                reply
                    .reject(russh::ChannelOpenFailure::AdministrativelyProhibited)
                    .await;
                return Ok(());
            };
            reply.accept().await;
            tokio::spawn(async move {
                match tokio::net::windows::named_pipe::ClientOptions::new().open(&pipe) {
                    Ok(mut local_agent) => {
                        let mut ssh_stream = channel.into_stream();
                        let _ =
                            tokio::io::copy_bidirectional(&mut ssh_stream, &mut local_agent).await;
                    }
                    Err(err) => {
                        tracing::warn!(
                            pipe = %pipe.display(),
                            "Windows SSH agent forward pipe open failed: {err}"
                        );
                    }
                }
            });
            Ok(())
        }
        #[cfg(all(not(unix), not(windows)))]
        {
            let _ = channel;
            reply
                .reject(russh::ChannelOpenFailure::AdministrativelyProhibited)
                .await;
            Ok(())
        }
    }
}

/// Active multiplexed SSH connection providing:
/// 1. Interactive PTY shell channel (supporting JumpServer, Bastion Expect scripts, TOTP 2FA, and Auto-Warpify)
/// 2. Multiplexed high-speed SFTP subsystem client
/// 3. Live SSH Port Forwarding (`-L` / `-R` / `-D` SOCKS5)
/// 4. Out-of-band `exec_lines` / `exec_capture` for remote completions, telemetry & MCP
pub struct SshConnection {
    pub profile: SshHostProfile,
    is_jumpserver: bool,
    shows_menu: bool,
    handle: Arc<Handle<ClientHandler>>,
    /// Kept alive if connected through a single- or multi-hop `ProxyJump` chain.
    _jump_handles: Vec<Arc<Handle<ClientHandler>>>,
    ctrl_tx: mpsc::UnboundedSender<ShellControl>,
    rt_handle: tokio::runtime::Handle,
    pub sftp: Option<Arc<SftpClient>>,
    pub tunnels: Arc<TunnelManager>,
    pub remote_home: String,
}

impl SshConnection {
    pub async fn connect(
        opts: SshConnectOptions,
        store: &SshHostStore,
        output_tx: mpsc::UnboundedSender<Vec<u8>>,
    ) -> Result<Self> {
        let remote_registry = Arc::new(RemoteForwardRegistry::default());
        let LoggedIn {
            handle,
            jump_handles,
            is_jumpserver,
        } = establish_authenticated_handle(&opts, store, Arc::clone(&remote_registry)).await?;
        let handle = Arc::new(handle);
        let shows_menu = shows_menu(&opts.profile, is_jumpserver);

        // Channel 1: Interactive PTY + Shell (bounded timeout so stalled servers never hang UI)
        let mut pty_channel = tokio::time::timeout(Duration::from_secs(10), async {
            let ch = handle
                .channel_open_session()
                .await
                .context("failed to open SSH shell channel")?;

            ch.request_pty(
                true,
                "xterm-256color",
                opts.cols.max(1),
                opts.rows.max(1),
                0,
                0,
                &[],
            )
            .await
            .context("failed to allocate remote PTY")?;

            let enable_agent_fwd = opts.forward_agent || opts.profile.forward_agent;
            if enable_agent_fwd
                && resolve_agent_socket(opts.agent_socket.as_deref()).is_some()
                && let Err(err) = ch.agent_forward(false).await
            {
                tracing::warn!("SSH agent forwarding request failed: {err}");
            }

            ch.request_shell(true)
                .await
                .context("failed to start remote interactive shell")?;
            Ok::<_, anyhow::Error>(ch)
        })
        .await
        .map_err(|_| anyhow!("打开远端 Shell 通道超时（10s）"))??;

        let (ctrl_tx, mut ctrl_rx) = mpsc::unbounded_channel::<ShellControl>();
        // The menu comes back after each host, so there the session looks after it.
        let auto_warpify = opts.profile.auto_warpify && !shows_menu;
        let mut hook = term_core::RemoteHookInstaller::starting_in(opts.start_in);

        // Channel 2: Multiplexed SFTP subsystem (non-fatal & 5s-bounded so slow SFTP never stalls shell)
        let (sftp, remote_home) =
            match tokio::time::timeout(Duration::from_secs(5), open_sftp_subsystem(&handle)).await {
                Ok(Ok((client, home))) => (Some(Arc::new(client)), home),
                Ok(Err(err)) => {
                    tracing::warn!("SFTP subsystem unavailable on {}: {err}", opts.profile.host);
                    (None, "/".to_string())
                }
                Err(_) => {
                    tracing::warn!("SFTP subsystem timed out on {}", opts.profile.host);
                    (None, "/".to_string())
                }
            };

        // Port Forwarding Manager (auto-starts rules marked `auto_start`)
        let tunnels = Arc::new(TunnelManager::new(
            Arc::clone(&handle),
            remote_registry,
            opts.profile.port_forwards.clone(),
        ));
        let tunnels_auto = Arc::clone(&tunnels);
        tokio::spawn(async move {
            tunnels_auto.start_auto_rules().await;
        });

        // Background pump bridging interactive SSH PTY <-> TerminalEngine.
        let ctrl_tx_warp = ctrl_tx.clone();
        tokio::spawn(async move {
            let mut warpified = false;
            let mut prompts = term_core::PromptWatch::default();
            // Not every prompt is known for one. JumpServer may show its menu first or ask something,
            // and would take what is typed too early for an answer.
            let has_timer = auto_warpify && !is_jumpserver;
            let warp_timer = tokio::time::sleep(Duration::from_millis(700));
            tokio::pin!(warp_timer);

            loop {
                tokio::select! {
                    _ = &mut warp_timer, if has_timer && !warpified => {
                        warpified = true;
                        let _ = ctrl_tx_warp.send(ShellControl::InstallHook);
                    }
                    msg = pty_channel.wait() => {
                        match msg {
                            Some(ChannelMsg::Data { data }) => {
                                // The prompt is there: the shell can be asked for blocks.
                                if auto_warpify
                                    && !warpified
                                    && prompts.on_output(&data)
                                        == term_core::LoginPromptState::ShellPromptReady
                                {
                                    warpified = true;
                                    let _ = ctrl_tx_warp.send(ShellControl::InstallHook);
                                }

                                // The shell answered: it can run our hook script and is waiting for it.
                                if let Some(script) = hook.on_output(&data) {
                                    let tx_script = ctrl_tx_warp.clone();
                                    tokio::spawn(async move {
                                        tokio::time::sleep(term_core::RemoteHookInstaller::SCRIPT_DELAY).await;
                                        let _ = tx_script.send(ShellControl::Write(script));
                                    });
                                }

                                if output_tx.send(data.to_vec()).is_err() {
                                    break;
                                }
                            }
                            Some(ChannelMsg::ExtendedData { data, .. }) => {
                                if output_tx.send(data.to_vec()).is_err() {
                                    break;
                                }
                            }
                            Some(ChannelMsg::Eof | ChannelMsg::Close) | None => break,
                            _ => {}
                        }
                    }
                    ctrl = ctrl_rx.recv() => {
                        match ctrl {
                            Some(ShellControl::Write(bytes)) => {
                                if pty_channel.data(&bytes[..]).await.is_err() {
                                    break;
                                }
                            }
                            Some(ShellControl::InstallHook) => {
                                warpified = true;
                                if pty_channel.data(&hook.begin()[..]).await.is_err() {
                                    break;
                                }
                            }
                            Some(ShellControl::Resize(cols, rows)) => {
                                let _ = pty_channel.window_change(cols, rows, 0, 0).await;
                            }
                            Some(ShellControl::Close) | None => {
                                let _ = pty_channel.eof().await;
                                let _ = pty_channel.close().await;
                                break;
                            }
                        }
                    }
                }
            }
        });

        Ok(Self {
            profile: opts.profile,
            is_jumpserver,
            shows_menu,
            handle,
            _jump_handles: jump_handles,
            ctrl_tx,
            rt_handle: tokio::runtime::Handle::current(),
            sftp,
            tunnels,
            remote_home,
        })
    }

    /// Connect a lightweight background sidecar SSH session (SFTP + Exec ONLY, no PTY)
    /// when the user typed `ssh user@host` directly inside a local terminal.
    pub async fn connect_sidecar(opts: SshConnectOptions, store: &SshHostStore) -> Result<Self> {
        let remote_registry = Arc::new(RemoteForwardRegistry::default());
        let LoggedIn {
            handle,
            jump_handles,
            is_jumpserver,
        } = establish_authenticated_handle(&opts, store, Arc::clone(&remote_registry)).await?;
        let shows_menu = shows_menu(&opts.profile, is_jumpserver);
        let handle = Arc::new(handle);
        let (sftp, remote_home) = match open_sftp_subsystem(&handle).await {
            Ok((client, home)) => (Some(Arc::new(client)), home),
            Err(err) => {
                tracing::warn!("Sidecar SFTP unavailable on {}: {err}", opts.profile.host);
                (None, "/".to_string())
            }
        };
        let tunnels = Arc::new(TunnelManager::new(
            Arc::clone(&handle),
            remote_registry,
            opts.profile.port_forwards.clone(),
        ));
        let (ctrl_tx, _ctrl_rx) = mpsc::unbounded_channel();
        Ok(Self {
            profile: opts.profile,
            is_jumpserver,
            shows_menu,
            handle,
            _jump_handles: jump_handles,
            ctrl_tx,
            rt_handle: tokio::runtime::Handle::current(),
            sftp,
            tunnels,
            remote_home,
        })
    }

    /// JumpServer is on the other side. It keeps a record of every command that is run beside the
    /// shell, so none may be run there without the user wanting it.
    pub fn is_jumpserver(&self) -> bool {
        self.is_jumpserver
    }

    /// The user has come in through the menu of JumpServer. The terminal is the only thing then that
    /// gets on to a host from there.
    pub fn shows_menu(&self) -> bool {
        self.shows_menu
    }

    /// Whether the server still answers.
    pub async fn is_alive(&self, patience: Duration) -> bool {
        let answered = tokio::time::timeout(patience, self.handle.send_ping()).await;
        matches!(answered, Ok(Ok(()))) && !self.handle.is_closed()
    }

    pub fn write_bytes(&self, bytes: &[u8]) -> Result<()> {
        self.ctrl_tx
            .send(ShellControl::Write(bytes.to_vec()))
            .map_err(|_| anyhow!("SSH shell channel closed"))
    }

    /// Ask the shell to switch to blocks. Does nothing in shells that do not support them.
    pub fn install_hook(&self) -> Result<()> {
        self.ctrl_tx
            .send(ShellControl::InstallHook)
            .map_err(|_| anyhow!("SSH shell channel closed"))
    }

    pub fn resize(&self, cols: u32, rows: u32) -> Result<()> {
        let _ = self
            .ctrl_tx
            .send(ShellControl::Resize(cols.max(1), rows.max(1)));
        Ok(())
    }

    pub fn close(&self) {
        let t = Arc::clone(&self.tunnels);
        // Safe to invoke from ANY thread (including GPUI AppKit main thread without a Tokio reactor!)
        self.rt_handle.spawn(async move {
            t.stop_all().await;
        });
        let _ = self.ctrl_tx.send(ShellControl::Close);
    }

    /// Open a `direct-tcpip` forwarded TCP channel through this SSH connection (used for RDP over SSH bastion).
    pub async fn open_direct_tcpip(
        &self,
        host_to_connect: String,
        port_to_connect: u32,
        originator_address: String,
        originator_port: u32,
    ) -> Result<russh::Channel<client::Msg>> {
        self.handle
            .channel_open_direct_tcpip(
                host_to_connect,
                port_to_connect,
                originator_address,
                originator_port,
            )
            .await
            .map_err(Into::into)
    }

    /// Execute an out-of-band command over a multiplexed SSH exec channel and capture
    /// stdout, stderr, and exit status (used by MCP `run_command`, telemetry, and completions).
    pub async fn exec_capture(
        &self,
        command: &str,
        cwd: &str,
        timeout: Duration,
    ) -> Result<ExecOutput> {
        if self.shows_menu {
            bail!("从 JumpServer 菜单进的窗口不能另外执行命令，给主机填上目标资产再连就可以");
        }
        let fut = async {
            let mut ch = self.handle.channel_open_session().await?;
            let wrapped = if cwd.trim().is_empty() {
                command.to_string()
            } else {
                let escaped_cwd = cwd.replace('\'', "'\"'\"'");
                format!("cd '{escaped_cwd}' 2>/dev/null; {command}")
            };
            ch.exec(true, wrapped.into_bytes()).await?;
            let mut stdout = Vec::new();
            let mut stderr = Vec::new();
            let mut exit_code = 0i32;

            while let Some(msg) = ch.wait().await {
                match msg {
                    ChannelMsg::Data { data } => {
                        if stdout.len() < 1024 * 1024 {
                            stdout.extend_from_slice(&data);
                        }
                    }
                    ChannelMsg::ExtendedData { data, .. } => {
                        if stderr.len() < 256 * 1024 {
                            stderr.extend_from_slice(&data);
                        }
                    }
                    ChannelMsg::ExitStatus { exit_status } => {
                        exit_code = exit_status as i32;
                    }
                    // Do NOT break on `ChannelMsg::Eof`: OpenSSH delivers `ExitStatus` after `Eof` and before `Close`.
                    ChannelMsg::Close => break,
                    _ => {}
                }
            }
            Ok::<ExecOutput, anyhow::Error>(ExecOutput {
                stdout: String::from_utf8_lossy(&stdout).to_string(),
                stderr: String::from_utf8_lossy(&stderr).to_string(),
                exit_code,
            })
        };
        tokio::time::timeout(timeout, fut)
            .await
            .context("remote exec timed out")?
    }

    /// Execute an ephemeral out-of-band command returning non-empty trimmed lines
    /// (used for remote dynamic completions like `git branch`, `docker ps`, `systemctl`).
    pub async fn exec_lines(
        &self,
        command: &str,
        cwd: &str,
        timeout: Duration,
    ) -> Result<Vec<String>> {
        let out = self.exec_capture(command, cwd, timeout).await?;
        Ok(out
            .stdout
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(ToOwned::to_owned)
            .collect())
    }

    /// Collect lightweight CPU / Memory / Load / Disk / Net telemetry via multiplexed exec channel.
    /// Pass `include_details = true` when the user opens the detail monitor popover to also fetch mounts & top processes.
    pub async fn sample_metrics(
        &self,
        cpu_state: &mut CpuDeltaState,
        include_details: bool,
    ) -> Option<RemoteMetrics> {
        let cmd = if include_details {
            TELEMETRY_DETAIL_PROBE_CMD
        } else {
            TELEMETRY_PROBE_CMD
        };
        let out = self
            .exec_capture(cmd, "", Duration::from_secs(3))
            .await
            .ok()?;
        parse_telemetry_output(&out.stdout, cpu_state)
    }
}

/// Forget the beginning of `text`, so that at most `max` bytes are left.
fn shows_menu(profile: &SshHostProfile, is_jumpserver: bool) -> bool {
    is_jumpserver && SshHostProfile::leads_to_a_menu(&profile.effective_ssh_user())
}

async fn open_sftp_subsystem(handle: &Handle<ClientHandler>) -> Result<(SftpClient, String)> {
    let channel = handle.channel_open_session().await?;
    channel.request_subsystem(true, "sftp").await?;
    let sftp_cfg = russh_sftp::client::Config {
        max_packet_len: 262_144,
        max_concurrent_reads: 32,
        max_concurrent_writes: 32,
        max_write_packet_len: 65_536,
        request_timeout_secs: 60,
    };
    let sftp = SftpSession::new_with_config(channel.into_stream(), sftp_cfg).await?;
    let client = SftpClient::new(sftp);
    let home = client
        .canonicalize(".")
        .await
        .unwrap_or_else(|_| "/".into());
    Ok((client, home))
}

fn build_russh_config(keepalive_secs: u16) -> Arc<Config> {
    Arc::new(Config {
        inactivity_timeout: None,
        keepalive_interval: (keepalive_secs > 0)
            .then(|| Duration::from_secs(u64::from(keepalive_secs))),
        keepalive_max: 6,
        // Generous 8 MB SSH flow-control window for high-throughput GB-scale SFTP transfers
        window_size: 8 * 1024 * 1024,
        maximum_packet_size: 32_768,
        ..Default::default()
    })
}

/// Headless SSH transport used by [`crate::tunnel::PersistentTunnelDaemon`] so always-on tunnels
/// stay connected without spawning a remote login shell (making them immune to remote `TMOUT`).
pub(crate) struct TunnelTransport {
    pub(crate) handle: Arc<Handle<ClientHandler>>,
    _jump_handles: Vec<Arc<Handle<ClientHandler>>>,
}

impl TunnelTransport {
    pub(crate) async fn connect(
        opts: &SshConnectOptions,
        store: &SshHostStore,
        remote_registry: Arc<RemoteForwardRegistry>,
    ) -> Result<Self> {
        let LoggedIn {
            handle,
            jump_handles,
            ..
        } = establish_authenticated_handle(opts, store, remote_registry).await?;
        Ok(Self {
            handle: Arc::new(handle),
            _jump_handles: jump_handles,
        })
    }

    pub(crate) async fn is_healthy(&self, patience: Duration) -> bool {
        if self.handle.is_closed() || self._jump_handles.iter().any(|h| h.is_closed()) {
            return false;
        }
        matches!(
            tokio::time::timeout(patience, self.handle.send_ping()).await,
            Ok(Ok(()))
        ) && !self.handle.is_closed()
    }
}

struct LoggedIn {
    handle: Handle<ClientHandler>,
    jump_handles: Vec<Arc<Handle<ClientHandler>>>,
    is_jumpserver: bool,
}

async fn connect(
    profile: &SshHostProfile,
    config: Arc<Config>,
    handler: ClientHandler,
) -> Result<(Handle<ClientHandler>, Watch)> {
    let (stream, watch) = Watch::connect(&profile.host, profile.port).await?;
    let handle = tokio::time::timeout(
        Duration::from_secs(12),
        client::connect_stream(config, stream, handler),
    )
    .await
    .map_err(|_| {
        anyhow!(
            "SSH 握手超时（12s），请确认 {}:{} 运行着 SSH 服务",
            profile.host,
            profile.port
        )
    })??;
    Ok((handle, watch))
}

async fn establish_authenticated_handle(
    opts: &SshConnectOptions,
    store: &SshHostStore,
    remote_registry: Arc<RemoteForwardRegistry>,
) -> Result<LoggedIn> {
    let cfg = build_russh_config(opts.profile.keepalive_secs);
    let resolved_agent_sock = resolve_agent_socket(opts.agent_socket.as_deref());
    let enable_agent_fwd = opts.forward_agent || opts.profile.forward_agent;
    let is_jumpserver = Arc::new(AtomicBool::new(opts.profile.is_jumpserver()));
    let handler = ClientHandler {
        host: opts.profile.host.clone(),
        port: opts.profile.port,
        trust_on_first_use: opts.trust_on_first_use,
        remote_forwards: remote_registry,
        forward_agent: enable_agent_fwd,
        agent_socket: resolved_agent_sock.clone(),
        is_jumpserver: Arc::clone(&is_jumpserver),
    };

    let jump_specs: Vec<&str> = opts
        .profile
        .proxy_jump
        .as_deref()
        .map(|s| {
            s.split(',')
                .map(str::trim)
                .filter(|seg| !seg.is_empty())
                .collect()
        })
        .unwrap_or_default();

    let mut jump_handles: Vec<Arc<Handle<ClientHandler>>> = Vec::new();

    let (mut handle, watch) = if !jump_specs.is_empty() {
        // Multi-hop ProxyJump chain: local -> hop1 -> hop2 -> ... -> target
        for spec in jump_specs {
            let jump_profile = resolve_jump_profile(spec, store);
            let jump_cfg = build_russh_config(jump_profile.keepalive_secs);
            let jump_opts = SshConnectOptions {
                profile: jump_profile,
                password: None,
                totp_secret: None,
                passphrase: opts.passphrase.clone(),
                cols: 80,
                rows: 24,
                trust_on_first_use: opts.trust_on_first_use,
                agent_socket: opts.agent_socket.clone(),
                forward_agent: false,
                // The question is the only place where its password can be typed.
                asker: opts.asker.clone().map(LoginAsker::for_passwords_too),
                start_in: None,
            };
            let is_jumpserver = Arc::new(AtomicBool::new(jump_opts.profile.is_jumpserver()));
            let jump_handler = ClientHandler {
                host: jump_opts.profile.host.clone(),
                port: jump_opts.profile.port,
                trust_on_first_use: opts.trust_on_first_use,
                remote_forwards: Arc::new(RemoteForwardRegistry::default()),
                forward_agent: false,
                agent_socket: resolved_agent_sock.clone(),
                is_jumpserver: Arc::clone(&is_jumpserver),
            };
            let (mut hop_handle, watch) = if let Some(prev) = jump_handles.last() {
                let tunnel = tokio::time::timeout(
                    Duration::from_secs(12),
                    prev.channel_open_direct_tcpip(
                        jump_opts.profile.host.clone(),
                        jump_opts.profile.port as u32,
                        "127.0.0.1",
                        0,
                    ),
                )
                .await
                .map_err(|_| anyhow!("跳板链连接下一跳 {} 超时（12s）", jump_opts.profile.host))?
                .with_context(|| {
                    format!("跳板链无法隧道连接至下一跳 {}", jump_opts.profile.host)
                })?;
                let handle = tokio::time::timeout(
                    Duration::from_secs(12),
                    client::connect_stream(jump_cfg, tunnel.into_stream(), jump_handler),
                )
                .await
                .map_err(|_| anyhow!("跳板节点 {} SSH 握手超时（12s）", jump_opts.profile.host))?
                .with_context(|| format!("连接跳板节点 {} 失败", jump_opts.profile.host))?;
                (handle, Watch::nothing())
            } else {
                connect(&jump_opts.profile, jump_cfg, jump_handler)
                    .await
                    .with_context(|| format!("连接首跳跳板机 {} 失败", jump_opts.profile.host))?
            };

            let is_jumpserver = is_jumpserver.load(Ordering::Relaxed);
            within(
                Duration::from_secs(15),
                jump_opts.asker.as_ref(),
                log_in(&mut hop_handle, &watch, &jump_opts, is_jumpserver),
            )
            .await
            .ok_or_else(|| anyhow!("跳板机「{}」登录超时（15s）", jump_opts.profile.name))?
            .map_err(|err| match err {
                LoginError::Cancelled => err.into(),
                // The password of the target would not help here.
                _ => anyhow!("跳板机「{}」登录失败：{err}", jump_opts.profile.name),
            })?;
            jump_handles.push(Arc::new(hop_handle));
        }

        let last_jump = jump_handles.last().expect("non-empty jump chain");
        let tunnel = tokio::time::timeout(
            Duration::from_secs(12),
            last_jump.channel_open_direct_tcpip(
                opts.profile.host.clone(),
                opts.profile.port as u32,
                "127.0.0.1",
                0,
            ),
        )
        .await
        .map_err(|_| anyhow!("经由跳板机连接 {} 超时（12s）", opts.profile.host))?
        .context("无法通过跳板机打开目标主机隧道")?;
        let handle = tokio::time::timeout(
            Duration::from_secs(12),
            client::connect_stream(cfg, tunnel.into_stream(), handler),
        )
        .await
        .map_err(|_| anyhow!("经由跳板机与 {} SSH 握手超时（12s）", opts.profile.host))?
        .with_context(|| format!("经由跳板机连接 {} 失败", opts.profile.host))?;
        (handle, Watch::nothing())
    } else {
        connect(&opts.profile, cfg, handler)
            .await
            .with_context(|| format!("无法连接到 {}:{}", opts.profile.host, opts.profile.port))?
    };

    let is_jumpserver = is_jumpserver.load(Ordering::Relaxed);
    within(
        Duration::from_secs(15),
        opts.asker.as_ref(),
        log_in(&mut handle, &watch, opts, is_jumpserver),
    )
    .await
    .ok_or_else(|| anyhow!("SSH 登录认证超时（15s），服务器未响应"))??;
    Ok(LoggedIn {
        handle,
        jump_handles,
        is_jumpserver,
    })
}

fn resolve_jump_profile(spec: &str, store: &SshHostStore) -> SshHostProfile {
    if let Some(found) = store.find_by_name_or_id(spec) {
        return found;
    }
    let (user, rest) = if let Some((u, r)) = spec.split_once('@') {
        (u.to_string(), r)
    } else {
        (
            std::env::var("USER").unwrap_or_else(|_| "root".into()),
            spec,
        )
    };
    let (host, port) = if let Some((h, p)) = rest.rsplit_once(':') {
        (h.to_string(), p.parse::<u16>().unwrap_or(22))
    } else {
        (rest.to_string(), 22)
    };
    let mut p = SshHostProfile::new(spec, host, user);
    p.port = port;
    p
}

/// Verify live host connectivity without opening a terminal tab or saving changes.
/// - For SSH hosts: runs full TCP + SSH handshake + ProxyJump + authentication (8s timeout, not
///   counting the time that somebody needs to answer the server).
/// - For RDP hosts: verifies direct TCP 3389 reachability (or jump host SSH handshake) (6s timeout).
///
/// Returns elapsed round-trip latency in milliseconds on success.
pub async fn test_host_connection(opts: SshConnectOptions, store: SshHostStore) -> Result<u128> {
    let started = std::time::Instant::now();
    if opts.profile.protocol == crate::profile::HostProtocol::Rdp {
        let addr = format!("{}:{}", opts.profile.host.trim(), opts.profile.port);
        if let Some(jump) = opts
            .profile
            .proxy_jump
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let first_hop = jump.split(',').next().unwrap_or(jump).trim();
            let jump_profile = resolve_jump_profile(first_hop, &store);
            let jump_opts = SshConnectOptions {
                profile: jump_profile,
                password: None,
                totp_secret: None,
                passphrase: opts.passphrase.clone(),
                cols: 80,
                rows: 24,
                trust_on_first_use: opts.trust_on_first_use,
                agent_socket: opts.agent_socket.clone(),
                forward_agent: false,
                // The question is the only place where its password can be typed.
                asker: opts.asker.clone().map(LoginAsker::for_passwords_too),
                start_in: None,
            };
            let login = establish_authenticated_handle(
                &jump_opts,
                &store,
                Arc::new(RemoteForwardRegistry::default()),
            );
            let limit = Duration::from_secs(8);
            let LoggedIn { handle, .. } = within(limit, opts.asker.as_ref(), login)
                .await
                .ok_or_else(|| anyhow!("连接跳板机超时（8s）"))??;
            let _ = handle
                .channel_open_direct_tcpip(
                    opts.profile.host.clone(),
                    opts.profile.port as u32,
                    "127.0.0.1",
                    0,
                )
                .await
                .with_context(|| format!("跳板机已通，但无法到达目标 RDP {addr}"))?;
            let _ = handle
                .disconnect(russh::Disconnect::ByApplication, "", "en")
                .await;
        } else {
            let _stream = tokio::time::timeout(
                Duration::from_secs(6),
                tokio::net::TcpStream::connect(&addr),
            )
            .await
            .map_err(|_| anyhow!("连接 RDP 端口 {addr} 超时（6s）"))?
            .with_context(|| format!("无法连接到 RDP 端口 {addr}"))?;
        }
        return Ok(started.elapsed().as_millis());
    }

    let forwards = Arc::new(RemoteForwardRegistry::default());
    let login = establish_authenticated_handle(&opts, &store, forwards);
    let LoggedIn { handle, .. } = within(Duration::from_secs(8), opts.asker.as_ref(), login)
        .await
        .ok_or_else(|| anyhow!("SSH 握手与认证超时（8s）"))??;
    let _ = handle
        .disconnect(russh::Disconnect::ByApplication, "", "en")
        .await;
    Ok(started.elapsed().as_millis())
}
