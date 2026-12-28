use std::collections::HashMap;
use std::net::Ipv6Addr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use parking_lot::{Mutex, RwLock};
use russh::client::Handle;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;

use crate::client::{ClientHandler, SshConnectOptions, TunnelTransport};
use crate::login::{LoginAsker, LoginError, configure_keepalive_tcp};
use crate::profile::{ForwardKind, PortForwardRule, SshHostProfile, SshHostStore};

/// Backoff ramp (in seconds) for persistent SSH tunnels; caps at 15s and retries forever.
const DAEMON_BACKOFF_SECS: [u64; 5] = [1, 2, 4, 8, 15];

pub fn daemon_backoff_secs(attempt: u32) -> u64 {
    let idx = (attempt.saturating_sub(1) as usize).min(DAEMON_BACKOFF_SECS.len() - 1);
    DAEMON_BACKOFF_SECS[idx]
}

fn configure_tokio_tcp(tcp: TcpStream) -> std::io::Result<TcpStream> {
    let std_tcp = tcp.into_std()?;
    configure_keepalive_tcp(&std_tcp);
    TcpStream::from_std(std_tcp)
}

/// Live runtime state for an SSH port-forwarding rule.
#[derive(Clone, Debug)]
pub struct TunnelStatus {
    pub rule: PortForwardRule,
    pub running: bool,
    pub active_conns: usize,
    pub bytes_tx: u64,
    pub bytes_rx: u64,
    pub error: Option<String>,
}

/// Connection health of a host's background persistent SSH tunnel transport.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DaemonConnState {
    Connecting,
    Connected,
    Reconnecting {
        attempt: u32,
        next_retry_secs: u64,
        last_error: Option<String>,
    },
    AuthPaused {
        error: String,
    },
}

impl DaemonConnState {
    pub fn label(&self) -> String {
        match self {
            Self::Connecting => "正在建立隧道连接…".into(),
            Self::Connected => "已保持连接 · 双层心跳保活中".into(),
            Self::Reconnecting {
                attempt,
                next_retry_secs,
                ..
            } => format!("断线重连中（第 {attempt} 次，{next_retry_secs} 秒后重试）…"),
            Self::AuthPaused { error } => format!("等待认证：{error}"),
        }
    }

    pub fn is_connected(&self) -> bool {
        matches!(self, Self::Connected)
    }

    pub fn is_reconnecting(&self) -> bool {
        matches!(self, Self::Connecting | Self::Reconnecting { .. })
    }
}

/// Snapshot of a single rule guarded by [`PersistentTunnelDaemon`].
#[derive(Clone, Debug)]
pub struct DaemonTunnelSnapshot {
    pub host_id: String,
    pub host_name: String,
    pub host_addr: String,
    pub keepalive_secs: u16,
    pub conn_state: DaemonConnState,
    pub reconnect_count: u64,
    pub connected_secs: Option<u64>,
    pub rule: PortForwardRule,
    pub active_conns: usize,
    pub bytes_tx: u64,
    pub bytes_rx: u64,
    pub error: Option<String>,
}

/// Registry shared between [`TunnelManager`] / [`PersistentTunnelDaemon`] and [`ClientHandler`] so
/// incoming remote-forward (`-R`) connections from the SSH server know which local target to dial.
#[derive(Default)]
pub struct RemoteForwardRegistry {
    /// Maps remote bound port -> `(target_host, target_port, active_conns, bytes_tx, bytes_rx)`.
    targets: RwLock<HashMap<u32, RemoteForwardTarget>>,
}

#[derive(Clone)]
pub struct RemoteForwardTarget {
    pub target_host: String,
    pub target_port: u16,
    pub active_conns: Arc<AtomicUsize>,
    pub bytes_tx: Arc<AtomicU64>,
    pub bytes_rx: Arc<AtomicU64>,
}

impl RemoteForwardRegistry {
    pub fn register(&self, remote_port: u32, target: RemoteForwardTarget) {
        self.targets.write().insert(remote_port, target);
    }

    pub fn unregister(&self, remote_port: u32) {
        self.targets.write().remove(&remote_port);
    }

    pub fn clear(&self) {
        self.targets.write().clear();
    }

    pub fn lookup(&self, remote_port: u32) -> Option<RemoteForwardTarget> {
        self.targets.read().get(&remote_port).cloned()
    }
}

struct RunningTunnel {
    rule: PortForwardRule,
    active_conns: Arc<AtomicUsize>,
    bytes_tx: Arc<AtomicU64>,
    bytes_rx: Arc<AtomicU64>,
    task: Option<JoinHandle<()>>,
    remote_bound_port: Option<u32>,
    error: Option<String>,
}

impl RunningTunnel {
    fn abort(&self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

/// Manages active Local (`-L`), Remote (`-R`), and Dynamic SOCKS5 (`-D`) tunnels
/// multiplexed over a live [`Handle<ClientHandler>`] inside an interactive terminal tab.
pub struct TunnelManager {
    handle: Arc<Handle<ClientHandler>>,
    remote_registry: Arc<RemoteForwardRegistry>,
    rules: RwLock<Vec<PortForwardRule>>,
    running: RwLock<HashMap<String, RunningTunnel>>,
    /// What was running before [`Self::pause`].
    paused: RwLock<Vec<PortForwardRule>>,
    /// Held while one is started, or two would be after the same port.
    starting: tokio::sync::Mutex<()>,
}

impl TunnelManager {
    pub fn new(
        handle: Arc<Handle<ClientHandler>>,
        remote_registry: Arc<RemoteForwardRegistry>,
        initial_rules: Vec<PortForwardRule>,
    ) -> Self {
        Self {
            handle,
            remote_registry,
            rules: RwLock::new(initial_rules),
            running: RwLock::new(HashMap::new()),
            paused: RwLock::default(),
            starting: tokio::sync::Mutex::default(),
        }
    }

    pub fn add_or_update_rule(&self, rule: PortForwardRule) {
        let mut rules = self.rules.write();
        if let Some(existing) = rules.iter_mut().find(|r| r.id == rule.id) {
            *existing = rule;
        } else {
            rules.push(rule);
        }
    }

    pub async fn remove_rule(&self, rule_id: &str) {
        self.stop_rule(rule_id).await;
        self.rules.write().retain(|r| r.id != rule_id);
    }

    pub fn rules_snapshot(&self) -> Vec<PortForwardRule> {
        self.rules.read().clone()
    }

    /// Starts rules marked `auto_start` that are NOT already managed as persistent daemon rules.
    pub async fn start_auto_rules(&self) {
        let auto: Vec<PortForwardRule> = self
            .rules
            .read()
            .iter()
            .filter(|r| r.auto_start && !r.keep_alive)
            .cloned()
            .collect();
        self.start_unless_running(auto).await;
    }

    async fn start_unless_running(&self, rules: Vec<PortForwardRule>) {
        for rule in rules {
            if self.running.read().contains_key(&rule.id) {
                continue;
            }
            if let Err(err) = self.start_rule(rule.clone()).await {
                tracing::warn!("自动启动 SSH 隧道 '{}' 失败: {err}", rule.name);
            }
        }
    }

    /// Stops everything, but remembers what was running for [`Self::continue_from`]. The ports are free
    /// when it is done.
    pub async fn pause(&self) {
        let running = std::mem::take(&mut *self.running.write());
        let running: Vec<RunningTunnel> = running.into_values().collect();
        running.iter().for_each(RunningTunnel::abort);
        let rules = running.iter().map(|tunnel| tunnel.rule.clone());
        self.paused.write().extend(rules);
        for tunnel in running {
            self.finish(tunnel).await;
        }
    }

    /// Takes over the rules of another connection, and starts those that were running there.
    pub async fn continue_from(&self, before: &Self) {
        for rule in before.rules_snapshot() {
            let is_known = self.rules.read().iter().any(|known| known.id == rule.id);
            if !is_known {
                self.add_or_update_rule(rule);
            }
        }
        let paused = before.paused.read().clone();
        self.start_unless_running(paused).await;
    }

    pub async fn start_rule(&self, rule: PortForwardRule) -> Result<()> {
        let _turn = self.starting.lock().await;
        self.add_or_update_rule(rule.clone());
        self.stop_rule(&rule.id).await;

        let active_conns = Arc::new(AtomicUsize::new(0));
        let bytes_tx = Arc::new(AtomicU64::new(0));
        let bytes_rx = Arc::new(AtomicU64::new(0));

        match rule.kind {
            ForwardKind::Local => {
                let bind_addr = format!("{}:{}", rule.bind_host, rule.bind_port);
                let listener = TcpListener::bind(&bind_addr)
                    .await
                    .with_context(|| format!("无法绑定本地端口 {bind_addr}"))?;
                let handle = Arc::clone(&self.handle);
                let target_host = rule.target_host.clone();
                let target_port = rule.target_port as u32;
                let conns = Arc::clone(&active_conns);
                let tx_cnt = Arc::clone(&bytes_tx);
                let rx_cnt = Arc::clone(&bytes_rx);

                let task = tokio::spawn(async move {
                    loop {
                        let Ok((tcp, peer)) = listener.accept().await else {
                            break;
                        };
                        let Ok(mut tcp) = configure_tokio_tcp(tcp) else {
                            continue;
                        };
                        let h = Arc::clone(&handle);
                        let th = target_host.clone();
                        let c = Arc::clone(&conns);
                        let tx = Arc::clone(&tx_cnt);
                        let rx = Arc::clone(&rx_cnt);
                        tokio::spawn(async move {
                            c.fetch_add(1, Ordering::Relaxed);
                            if let Ok(channel) = h
                                .channel_open_direct_tcpip(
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
                            c.fetch_sub(1, Ordering::Relaxed);
                        });
                    }
                });

                self.running.write().insert(
                    rule.id.clone(),
                    RunningTunnel {
                        rule,
                        active_conns,
                        bytes_tx,
                        bytes_rx,
                        task: Some(task),
                        remote_bound_port: None,
                        error: None,
                    },
                );
            }
            ForwardKind::DynamicSocks5 => {
                let bind_addr = format!("{}:{}", rule.bind_host, rule.bind_port);
                let listener = TcpListener::bind(&bind_addr)
                    .await
                    .with_context(|| format!("无法绑定 SOCKS5 代理端口 {bind_addr}"))?;
                let handle = Arc::clone(&self.handle);
                let conns = Arc::clone(&active_conns);
                let tx_cnt = Arc::clone(&bytes_tx);
                let rx_cnt = Arc::clone(&bytes_rx);

                let task = tokio::spawn(async move {
                    loop {
                        let Ok((tcp, peer)) = listener.accept().await else {
                            break;
                        };
                        let Ok(tcp) = configure_tokio_tcp(tcp) else {
                            continue;
                        };
                        let h = Arc::clone(&handle);
                        let c = Arc::clone(&conns);
                        let tx = Arc::clone(&tx_cnt);
                        let rx = Arc::clone(&rx_cnt);
                        tokio::spawn(async move {
                            c.fetch_add(1, Ordering::Relaxed);
                            let _ = handle_socks5_client(tcp, peer, h, tx, rx, None).await;
                            c.fetch_sub(1, Ordering::Relaxed);
                        });
                    }
                });

                self.running.write().insert(
                    rule.id.clone(),
                    RunningTunnel {
                        rule,
                        active_conns,
                        bytes_tx,
                        bytes_rx,
                        task: Some(task),
                        remote_bound_port: None,
                        error: None,
                    },
                );
            }
            ForwardKind::Remote => {
                let actual_port = self
                    .handle
                    .tcpip_forward(rule.bind_host.clone(), rule.bind_port as u32)
                    .await
                    .with_context(|| {
                        format!("远端端口转发失败 {}:{}", rule.bind_host, rule.bind_port)
                    })?;
                let effective_port = if actual_port == 0 {
                    rule.bind_port as u32
                } else {
                    actual_port
                };
                self.remote_registry.register(
                    effective_port,
                    RemoteForwardTarget {
                        target_host: rule.target_host.clone(),
                        target_port: rule.target_port,
                        active_conns: Arc::clone(&active_conns),
                        bytes_tx: Arc::clone(&bytes_tx),
                        bytes_rx: Arc::clone(&bytes_rx),
                    },
                );
                self.running.write().insert(
                    rule.id.clone(),
                    RunningTunnel {
                        rule,
                        active_conns,
                        bytes_tx,
                        bytes_rx,
                        task: None,
                        remote_bound_port: Some(effective_port),
                        error: None,
                    },
                );
            }
        }
        Ok(())
    }

    pub async fn stop_rule(&self, rule_id: &str) {
        let removed = self.running.write().remove(rule_id);
        if let Some(tunnel) = removed {
            tunnel.abort();
            self.finish(tunnel).await;
        }
    }

    /// Waits until the port of a tunnel is free again.
    async fn finish(&self, tunnel: RunningTunnel) {
        if let Some(task) = tunnel.task {
            let _ = task.await;
        }
        if let Some(remote_port) = tunnel.remote_bound_port {
            self.remote_registry.unregister(remote_port);
            let cancelled = self
                .handle
                .cancel_tcpip_forward(tunnel.rule.bind_host, remote_port);
            let _ = tokio::time::timeout(Duration::from_secs(2), cancelled).await;
        }
    }

    pub async fn stop_all(&self) {
        let ids: Vec<String> = self.running.read().keys().cloned().collect();
        for id in ids {
            self.stop_rule(&id).await;
        }
    }

    pub fn statuses(&self) -> Vec<TunnelStatus> {
        let rules = self.rules.read();
        let running = self.running.read();
        rules
            .iter()
            .map(|r| {
                if let Some(run) = running.get(&r.id) {
                    TunnelStatus {
                        rule: r.clone(),
                        running: true,
                        active_conns: run.active_conns.load(Ordering::Relaxed),
                        bytes_tx: run.bytes_tx.load(Ordering::Relaxed),
                        bytes_rx: run.bytes_rx.load(Ordering::Relaxed),
                        error: run.error.clone(),
                    }
                } else {
                    TunnelStatus {
                        rule: r.clone(),
                        running: false,
                        active_conns: 0,
                        bytes_tx: 0,
                        bytes_rx: 0,
                        error: None,
                    }
                }
            })
            .collect()
    }
}

// =================================================================================================
// Persistent Always-On SSH Tunnel Daemon (Infinite Self-Healing Auto-Reconnect)
// =================================================================================================

struct DaemonRuleEntry {
    rule: RwLock<PortForwardRule>,
    active_conns: Arc<AtomicUsize>,
    bytes_tx: Arc<AtomicU64>,
    bytes_rx: Arc<AtomicU64>,
    listener_task: Mutex<Option<JoinHandle<()>>>,
    /// Bound remote port on the current transport generation (for `-R` rules).
    remote_bound_port: Mutex<Option<(u64, u32)>>,
    error: RwLock<Option<String>>,
}

impl DaemonRuleEntry {
    fn abort_listener(&self) -> Option<JoinHandle<()>> {
        let task = self.listener_task.lock().take();
        if let Some(t) = &task {
            t.abort();
        }
        task
    }
}

struct HostTunnelGroup {
    host_id: String,
    profile: RwLock<SshHostProfile>,
    store: RwLock<SshHostStore>,
    agent_socket: RwLock<Option<String>>,
    forward_agent: AtomicBool,
    asker: Mutex<Option<LoginAsker>>,
    remote_registry: Arc<RemoteForwardRegistry>,
    handle_tx: watch::Sender<Option<Arc<Handle<ClientHandler>>>>,
    handle_rx: watch::Receiver<Option<Arc<Handle<ClientHandler>>>>,
    state: RwLock<DaemonConnState>,
    connected_at: RwLock<Option<Instant>>,
    reconnect_count: AtomicU64,
    transport_gen: AtomicU64,
    rules: RwLock<HashMap<String, Arc<DaemonRuleEntry>>>,
    wake_notify: Notify,
    kick_reconnect: Arc<Notify>,
    sync_remotes_notify: Notify,
    supervisor_task: Mutex<Option<JoinHandle<()>>>,
}

/// Process-wide background supervisor keeping SSH tunnels (`-L`, `-R`, `-D SOCKS5`) alive
/// independently of terminal tabs, with dual-layer TCP/SSH keepalives, active ping watchdogs,
/// continuous local port binding, and infinite exponential-backoff auto-reconnect.
pub struct PersistentTunnelDaemon {
    rt: tokio::runtime::Handle,
    hosts: RwLock<HashMap<String, Arc<HostTunnelGroup>>>,
    revision: Arc<AtomicU64>,
}

impl PersistentTunnelDaemon {
    pub fn new(rt: tokio::runtime::Handle) -> Self {
        Self {
            rt,
            hosts: RwLock::new(HashMap::new()),
            revision: Arc::new(AtomicU64::new(1)),
        }
    }

    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Relaxed)
    }

    fn bump_revision(&self) {
        self.revision.fetch_add(1, Ordering::Relaxed);
    }

    pub fn active_rule_count(&self) -> usize {
        self.hosts
            .read()
            .values()
            .map(|g| g.rules.read().len())
            .sum()
    }

    pub fn active_host_count(&self) -> usize {
        self.hosts
            .read()
            .values()
            .filter(|g| !g.rules.read().is_empty())
            .count()
    }

    pub fn reconnecting_host_count(&self) -> usize {
        self.hosts
            .read()
            .values()
            .filter(|g| !g.rules.read().is_empty() && g.state.read().is_reconnecting())
            .count()
    }

    pub fn is_rule_active(&self, host_id: &str, rule_id: &str) -> bool {
        self.hosts
            .read()
            .get(host_id)
            .is_some_and(|g| g.rules.read().contains_key(rule_id))
    }

    pub fn host_state(&self, host_id: &str) -> Option<(DaemonConnState, u64, Option<u64>)> {
        let hosts = self.hosts.read();
        let group = hosts.get(host_id)?;
        if group.rules.read().is_empty() {
            return None;
        }
        let state = group.state.read().clone();
        let reconnects = group.reconnect_count.load(Ordering::Relaxed);
        let secs = group.connected_at.read().map(|t| t.elapsed().as_secs());
        Some((state, reconnects, secs))
    }

    /// Returns the cached [`SshHostProfile`] for an active host group, including ad-hoc
    /// quick-connect or `~/.ssh/config` hosts that are not stored in `saved_hosts`.
    pub fn host_profile(&self, host_id: &str) -> Option<SshHostProfile> {
        let hosts = self.hosts.read();
        let group = hosts.get(host_id)?;
        Some(group.profile.read().clone())
    }

    pub fn snapshots(&self) -> Vec<DaemonTunnelSnapshot> {
        let hosts: Vec<Arc<HostTunnelGroup>> = self.hosts.read().values().cloned().collect();
        let mut out = Vec::new();
        for group in hosts {
            let profile = group.profile.read().clone();
            let conn_state = group.state.read().clone();
            let reconnect_count = group.reconnect_count.load(Ordering::Relaxed);
            let connected_secs = group.connected_at.read().map(|t| t.elapsed().as_secs());
            let keepalive_secs = effective_daemon_keepalive(profile.keepalive_secs);
            let entries: Vec<Arc<DaemonRuleEntry>> = group.rules.read().values().cloned().collect();
            for entry in entries {
                let rule = entry.rule.read().clone();
                out.push(DaemonTunnelSnapshot {
                    host_id: group.host_id.clone(),
                    host_name: profile.name.clone(),
                    host_addr: profile.display_address(),
                    keepalive_secs,
                    conn_state: conn_state.clone(),
                    reconnect_count,
                    connected_secs,
                    rule,
                    active_conns: entry.active_conns.load(Ordering::Relaxed),
                    bytes_tx: entry.bytes_tx.load(Ordering::Relaxed),
                    bytes_rx: entry.bytes_rx.load(Ordering::Relaxed),
                    error: entry.error.read().clone(),
                });
            }
        }
        out.sort_by(|a, b| {
            a.host_name
                .cmp(&b.host_name)
                .then_with(|| a.rule.bind_port.cmp(&b.rule.bind_port))
        });
        out
    }

    /// Immediately wakes all active tunnel supervisors (e.g. after system wake or manual probe).
    pub fn notify_wake(&self) {
        for group in self.hosts.read().values() {
            group.wake_notify.notify_one();
        }
    }

    /// Refreshes cached host profile & store snapshots when a host is edited in SSH Manager.
    pub fn update_host_profile(&self, profile: SshHostProfile, store: SshHostStore) {
        if let Some(group) = self.hosts.read().get(&profile.id) {
            *group.profile.write() = profile;
            *group.store.write() = store;
        }
    }

    /// Starts (or restarts) a persistent rule under [`PersistentTunnelDaemon`].
    /// Local (`-L`) and SOCKS5 (`-D`) ports are bound immediately so bind conflicts surface right away,
    /// and remain continuously bound across automatic SSH transport reconnects.
    pub async fn start_rule(
        &self,
        profile: SshHostProfile,
        rule: PortForwardRule,
        agent_socket: Option<String>,
        forward_agent: bool,
        asker: Option<LoginAsker>,
        store: SshHostStore,
    ) -> Result<()> {
        let host_id = profile.id.clone();
        // Stop any existing instance of this exact rule first so its port is freed cleanly.
        self.stop_rule_only(&host_id, &rule.id).await;

        let group = {
            let mut hosts = self.hosts.write();
            if let Some(existing) = hosts.get(&host_id) {
                *existing.profile.write() = profile;
                *existing.store.write() = store;
                *existing.agent_socket.write() = agent_socket;
                existing
                    .forward_agent
                    .store(forward_agent, Ordering::Relaxed);
                if asker.is_some() {
                    *existing.asker.lock() = asker;
                }
                Arc::clone(existing)
            } else {
                let (handle_tx, handle_rx) = watch::channel(None);
                let g = Arc::new(HostTunnelGroup {
                    host_id: host_id.clone(),
                    profile: RwLock::new(profile),
                    store: RwLock::new(store),
                    agent_socket: RwLock::new(agent_socket),
                    forward_agent: AtomicBool::new(forward_agent),
                    asker: Mutex::new(asker),
                    remote_registry: Arc::new(RemoteForwardRegistry::default()),
                    handle_tx,
                    handle_rx,
                    state: RwLock::new(DaemonConnState::Connecting),
                    connected_at: RwLock::new(None),
                    reconnect_count: AtomicU64::new(0),
                    transport_gen: AtomicU64::new(0),
                    rules: RwLock::new(HashMap::new()),
                    wake_notify: Notify::new(),
                    kick_reconnect: Arc::new(Notify::new()),
                    sync_remotes_notify: Notify::new(),
                    supervisor_task: Mutex::new(None),
                });
                hosts.insert(host_id.clone(), Arc::clone(&g));
                g
            }
        };

        let active_conns = Arc::new(AtomicUsize::new(0));
        let bytes_tx = Arc::new(AtomicU64::new(0));
        let bytes_rx = Arc::new(AtomicU64::new(0));

        let listener_task = match rule.kind {
            ForwardKind::Local => {
                let bind_addr = format!("{}:{}", rule.bind_host, rule.bind_port);
                let listener = TcpListener::bind(&bind_addr)
                    .await
                    .with_context(|| format!("无法绑定本地端口 {bind_addr}（可能已被占用）"))?;
                let rx_watch = group.handle_rx.clone();
                let kick = Arc::clone(&group.kick_reconnect);
                let target_host = rule.target_host.clone();
                let target_port = rule.target_port as u32;
                let conns = Arc::clone(&active_conns);
                let tx_cnt = Arc::clone(&bytes_tx);
                let rx_cnt = Arc::clone(&bytes_rx);

                Some(self.rt.spawn(async move {
                    loop {
                        let Ok((tcp, peer)) = listener.accept().await else {
                            break;
                        };
                        let Ok(mut tcp) = configure_tokio_tcp(tcp) else {
                            continue;
                        };
                        let mut rx = rx_watch.clone();
                        let kick_inner = Arc::clone(&kick);
                        let th = target_host.clone();
                        let c = Arc::clone(&conns);
                        let tx = Arc::clone(&tx_cnt);
                        let rx_bytes = Arc::clone(&rx_cnt);
                        tokio::spawn(async move {
                            c.fetch_add(1, Ordering::Relaxed);
                            if let Some(h) =
                                wait_for_live_handle(&mut rx, Duration::from_secs(12)).await
                            {
                                match h
                                    .channel_open_direct_tcpip(
                                        th,
                                        target_port,
                                        peer.ip().to_string(),
                                        peer.port() as u32,
                                    )
                                    .await
                                {
                                    Ok(channel) => {
                                        let mut ssh_stream = channel.into_stream();
                                        if let Ok((to_ssh, from_ssh)) =
                                            tokio::io::copy_bidirectional(&mut tcp, &mut ssh_stream)
                                                .await
                                        {
                                            tx.fetch_add(to_ssh, Ordering::Relaxed);
                                            rx_bytes.fetch_add(from_ssh, Ordering::Relaxed);
                                        }
                                    }
                                    Err(_) if h.is_closed() => {
                                        kick_inner.notify_one();
                                    }
                                    Err(_) => {}
                                }
                            }
                            c.fetch_sub(1, Ordering::Relaxed);
                        });
                    }
                }))
            }
            ForwardKind::DynamicSocks5 => {
                let bind_addr = format!("{}:{}", rule.bind_host, rule.bind_port);
                let listener = TcpListener::bind(&bind_addr).await.with_context(|| {
                    format!("无法绑定 SOCKS5 代理端口 {bind_addr}（可能已被占用）")
                })?;
                let rx_watch = group.handle_rx.clone();
                let kick = Arc::clone(&group.kick_reconnect);
                let conns = Arc::clone(&active_conns);
                let tx_cnt = Arc::clone(&bytes_tx);
                let rx_cnt = Arc::clone(&bytes_rx);

                Some(self.rt.spawn(async move {
                    loop {
                        let Ok((tcp, peer)) = listener.accept().await else {
                            break;
                        };
                        let Ok(tcp) = configure_tokio_tcp(tcp) else {
                            continue;
                        };
                        let mut rx = rx_watch.clone();
                        let kick_inner = Arc::clone(&kick);
                        let c = Arc::clone(&conns);
                        let tx = Arc::clone(&tx_cnt);
                        let rx_bytes = Arc::clone(&rx_cnt);
                        tokio::spawn(async move {
                            c.fetch_add(1, Ordering::Relaxed);
                            if let Some(h) =
                                wait_for_live_handle(&mut rx, Duration::from_secs(12)).await
                            {
                                let _ = handle_socks5_client(
                                    tcp,
                                    peer,
                                    h,
                                    tx,
                                    rx_bytes,
                                    Some(kick_inner),
                                )
                                .await;
                            }
                            c.fetch_sub(1, Ordering::Relaxed);
                        });
                    }
                }))
            }
            ForwardKind::Remote => None,
        };

        let is_remote = rule.kind == ForwardKind::Remote;
        let entry = Arc::new(DaemonRuleEntry {
            rule: RwLock::new(rule.clone()),
            active_conns,
            bytes_tx,
            bytes_rx,
            listener_task: Mutex::new(listener_task),
            remote_bound_port: Mutex::new(None),
            error: RwLock::new(None),
        });
        group.rules.write().insert(rule.id.clone(), entry);
        if is_remote {
            group.sync_remotes_notify.notify_one();
        }
        self.ensure_supervisor_running(&group);
        group.wake_notify.notify_one();
        self.bump_revision();
        Ok(())
    }

    async fn stop_rule_only(&self, host_id: &str, rule_id: &str) -> Option<Arc<HostTunnelGroup>> {
        let group = self.hosts.read().get(host_id).cloned()?;
        let removed = group.rules.write().remove(rule_id);
        if let Some(entry) = removed {
            if let Some(task) = entry.abort_listener() {
                let _ = task.await;
            }
            let bound = entry.remote_bound_port.lock().take();
            if let Some((_, remote_port)) = bound {
                group.remote_registry.unregister(remote_port);
                let live_handle = group.handle_rx.borrow().clone();
                if let Some(handle) = live_handle {
                    let bind_host = entry.rule.read().bind_host.clone();
                    let _ = tokio::time::timeout(
                        Duration::from_secs(2),
                        handle.cancel_tcpip_forward(bind_host, remote_port),
                    )
                    .await;
                }
            }
            self.bump_revision();
        }
        Some(group)
    }

    /// Stops a single rule; if no persistent rules remain on that host, tears down its SSH transport.
    pub async fn stop_rule(&self, host_id: &str, rule_id: &str) {
        let Some(group) = self.stop_rule_only(host_id, rule_id).await else {
            return;
        };
        let should_cleanup = group.rules.read().is_empty();
        if should_cleanup {
            let mut hosts = self.hosts.write();
            if hosts
                .get(host_id)
                .is_some_and(|g| g.rules.read().is_empty())
                && let Some(g) = hosts.remove(host_id)
            {
                let _ = g.handle_tx.send(None);
                g.remote_registry.clear();
                if let Some(sup) = g.supervisor_task.lock().take() {
                    sup.abort();
                }
            }
            self.bump_revision();
        }
    }

    /// Stops all persistent rules for a given host (e.g. when the host itself is deleted).
    pub async fn stop_host(&self, host_id: &str) {
        let rule_ids: Vec<String> = self
            .hosts
            .read()
            .get(host_id)
            .map(|g| g.rules.read().keys().cloned().collect())
            .unwrap_or_default();
        for rule_id in rule_ids {
            self.stop_rule(host_id, &rule_id).await;
        }
    }

    fn ensure_supervisor_running(&self, group: &Arc<HostTunnelGroup>) {
        let mut sup_guard = group.supervisor_task.lock();
        let needs_spawn = match &*sup_guard {
            Some(handle) => handle.is_finished(),
            None => true,
        };
        if !needs_spawn {
            return;
        }
        let g = Arc::clone(group);
        let rev = Arc::clone(&self.revision);
        let task = self.rt.spawn(async move {
            run_host_supervisor(g, rev).await;
        });
        *sup_guard = Some(task);
    }
}

fn effective_daemon_keepalive(configured: u16) -> u16 {
    if configured == 0 {
        15
    } else {
        configured.clamp(5, 60)
    }
}

async fn wait_for_live_handle(
    rx: &mut watch::Receiver<Option<Arc<Handle<ClientHandler>>>>,
    timeout: Duration,
) -> Option<Arc<Handle<ClientHandler>>> {
    if let Some(h) = rx.borrow().clone()
        && !h.is_closed()
    {
        return Some(h);
    }
    let wait = async {
        while rx.changed().await.is_ok() {
            if let Some(h) = rx.borrow().clone()
                && !h.is_closed()
            {
                return Some(h);
            }
        }
        None
    };
    tokio::time::timeout(timeout, wait).await.unwrap_or(None)
}

async fn sync_remote_forwards(
    handle: &Arc<Handle<ClientHandler>>,
    gen_id: u64,
    group: &HostTunnelGroup,
    revision: &AtomicU64,
) {
    let entries: Vec<Arc<DaemonRuleEntry>> = group.rules.read().values().cloned().collect();
    for entry in entries {
        let rule = entry.rule.read().clone();
        if rule.kind != ForwardKind::Remote {
            continue;
        }
        if entry
            .remote_bound_port
            .lock()
            .is_some_and(|(g, _)| g == gen_id)
        {
            continue;
        }
        match handle
            .tcpip_forward(rule.bind_host.clone(), rule.bind_port as u32)
            .await
        {
            Ok(actual_port) => {
                let effective_port = if actual_port == 0 {
                    rule.bind_port as u32
                } else {
                    actual_port
                };
                group.remote_registry.register(
                    effective_port,
                    RemoteForwardTarget {
                        target_host: rule.target_host.clone(),
                        target_port: rule.target_port,
                        active_conns: Arc::clone(&entry.active_conns),
                        bytes_tx: Arc::clone(&entry.bytes_tx),
                        bytes_rx: Arc::clone(&entry.bytes_rx),
                    },
                );
                *entry.remote_bound_port.lock() = Some((gen_id, effective_port));
                *entry.error.write() = None;
                revision.fetch_add(1, Ordering::Relaxed);
            }
            Err(err) => {
                *entry.error.write() = Some(format!(
                    "远端端口转发失败 {}:{} ({err})",
                    rule.bind_host, rule.bind_port
                ));
                revision.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

async fn run_host_supervisor(group: Arc<HostTunnelGroup>, revision: Arc<AtomicU64>) {
    let mut attempt: u32 = 0;
    let mut ever_connected = false;

    loop {
        if group.rules.read().is_empty() {
            let _ = group.handle_tx.send(None);
            break;
        }

        let mut profile = group.profile.read().clone();
        profile.keepalive_secs = effective_daemon_keepalive(profile.keepalive_secs);
        let store = group.store.read().clone();
        let agent_socket = group.agent_socket.read().clone();
        let forward_agent = group.forward_agent.load(Ordering::Relaxed);
        let asker = group.asker.lock().take();
        let is_attended = asker.is_some();

        if attempt == 0 {
            *group.state.write() = DaemonConnState::Connecting;
            revision.fetch_add(1, Ordering::Relaxed);
        }

        let opts = SshConnectOptions {
            forward_agent: forward_agent || profile.forward_agent,
            profile: profile.clone(),
            password: None,
            totp_secret: None,
            passphrase: None,
            cols: 80,
            rows: 24,
            trust_on_first_use: true,
            agent_socket,
            asker,
            start_in: None,
        };

        group.remote_registry.clear();
        match TunnelTransport::connect(&opts, &store, Arc::clone(&group.remote_registry)).await {
            Ok(transport) => {
                if ever_connected || attempt > 0 {
                    group.reconnect_count.fetch_add(1, Ordering::Relaxed);
                }
                ever_connected = true;
                let gen_id = group.transport_gen.fetch_add(1, Ordering::Relaxed) + 1;
                sync_remote_forwards(&transport.handle, gen_id, &group, &revision).await;

                let _ = group.handle_tx.send(Some(Arc::clone(&transport.handle)));
                *group.connected_at.write() = Some(Instant::now());
                *group.state.write() = DaemonConnState::Connected;
                revision.fetch_add(1, Ordering::Relaxed);

                let probe_every =
                    Duration::from_secs(u64::from(profile.keepalive_secs.clamp(8, 20)));
                loop {
                    if group.rules.read().is_empty() {
                        let _ = group.handle_tx.send(None);
                        return;
                    }
                    let patience = tokio::select! {
                        _ = tokio::time::sleep(probe_every) => Duration::from_secs(8),
                        _ = group.kick_reconnect.notified() => Duration::from_secs(4),
                        _ = group.wake_notify.notified() => Duration::from_secs(5),
                        _ = group.sync_remotes_notify.notified() => {
                            sync_remote_forwards(&transport.handle, gen_id, &group, &revision).await;
                            continue;
                        }
                    };
                    if !transport.is_healthy(patience).await {
                        tracing::info!(
                            host = %profile.name,
                            "常驻 SSH 隧道检测到连接中断，立即启动自动重连"
                        );
                        break;
                    }
                }

                let _ = group.handle_tx.send(None);
                *group.connected_at.write() = None;
                group.remote_registry.clear();
            }
            Err(err) => {
                let login_err = err.downcast_ref::<LoginError>();
                let msg = login_err.map_or_else(|| format!("{err:#}"), ToString::to_string);
                if matches!(login_err, Some(LoginError::Cancelled))
                    || (!is_attended && login_err.is_some_and(LoginError::needs_the_user))
                {
                    *group.state.write() = DaemonConnState::AuthPaused { error: msg };
                    revision.fetch_add(1, Ordering::Relaxed);
                    // Pause until the user triggers wake/retry with credentials unlocked, so we
                    // never hammer the remote SSH server with rejected auth attempts.
                    group.wake_notify.notified().await;
                    attempt = 0;
                    continue;
                }

                attempt = attempt.saturating_add(1);
                let wait_secs = daemon_backoff_secs(attempt);
                *group.state.write() = DaemonConnState::Reconnecting {
                    attempt,
                    next_retry_secs: wait_secs,
                    last_error: Some(msg),
                };
                revision.fetch_add(1, Ordering::Relaxed);

                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(wait_secs)) => {}
                    _ = group.wake_notify.notified() => {}
                }
                continue;
            }
        }

        // Immediate 1-second initial retry right after an established transport drops.
        attempt = 1;
        let wait_secs = daemon_backoff_secs(attempt);
        *group.state.write() = DaemonConnState::Reconnecting {
            attempt,
            next_retry_secs: wait_secs,
            last_error: None,
        };
        revision.fetch_add(1, Ordering::Relaxed);
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(wait_secs)) => {}
            _ = group.wake_notify.notified() => {}
        }
    }
}

/// Minimal RFC 1928 SOCKS5 CONNECT proxy routed over SSH `direct-tcpip`.
async fn handle_socks5_client(
    mut tcp: TcpStream,
    peer: std::net::SocketAddr,
    handle: Arc<Handle<ClientHandler>>,
    bytes_tx: Arc<AtomicU64>,
    bytes_rx: Arc<AtomicU64>,
    kick_on_closed: Option<Arc<Notify>>,
) -> Result<()> {
    // 1. Greeting: [VER=5, NMETHODS, METHODS...]
    let mut head = [0u8; 2];
    tcp.read_exact(&mut head).await?;
    if head[0] != 0x05 {
        bail!("unsupported SOCKS version");
    }
    let mut methods = vec![0u8; head[1] as usize];
    tcp.read_exact(&mut methods).await?;
    // Reply: no authentication required (0x00)
    tcp.write_all(&[0x05, 0x00]).await?;

    // 2. Request: [VER=5, CMD=1(CONNECT), RSV=0, ATYP, DST.ADDR, DST.PORT]
    let mut req = [0u8; 4];
    tcp.read_exact(&mut req).await?;
    if req[0] != 0x05 || req[1] != 0x01 {
        let _ = tcp
            .write_all(&[0x05, 0x07, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
            .await;
        bail!("unsupported SOCKS5 command");
    }

    let dest_host = match req[3] {
        0x01 => {
            let mut ip = [0u8; 4];
            tcp.read_exact(&mut ip).await?;
            format!("{}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3])
        }
        0x03 => {
            let mut len = [0u8; 1];
            tcp.read_exact(&mut len).await?;
            let mut domain = vec![0u8; len[0] as usize];
            tcp.read_exact(&mut domain).await?;
            String::from_utf8_lossy(&domain).to_string()
        }
        0x04 => {
            let mut ip = [0u8; 16];
            tcp.read_exact(&mut ip).await?;
            Ipv6Addr::from(ip).to_string()
        }
        _ => bail!("unsupported SOCKS5 address type"),
    };

    let mut port_buf = [0u8; 2];
    tcp.read_exact(&mut port_buf).await?;
    let dest_port = u16::from_be_bytes(port_buf) as u32;

    match handle
        .channel_open_direct_tcpip(
            dest_host,
            dest_port,
            peer.ip().to_string(),
            peer.port() as u32,
        )
        .await
    {
        Ok(channel) => {
            tcp.write_all(&[0x05, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                .await?;
            let mut ssh_stream = channel.into_stream();
            let (to_ssh, from_ssh) =
                tokio::io::copy_bidirectional(&mut tcp, &mut ssh_stream).await?;
            bytes_tx.fetch_add(to_ssh, Ordering::Relaxed);
            bytes_rx.fetch_add(from_ssh, Ordering::Relaxed);
            Ok(())
        }
        Err(err) => {
            if handle.is_closed()
                && let Some(kick) = kick_on_closed
            {
                kick.notify_one();
            }
            let _ = tcp
                .write_all(&[0x05, 0x05, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                .await;
            Err(err.into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daemon_backoff_ramps_and_never_stops_retrying() {
        assert_eq!(daemon_backoff_secs(1), 1);
        assert_eq!(daemon_backoff_secs(2), 2);
        assert_eq!(daemon_backoff_secs(3), 4);
        assert_eq!(daemon_backoff_secs(4), 8);
        assert_eq!(daemon_backoff_secs(5), 15);
        for attempt in [6, 20, 100, 10_000, u32::MAX] {
            assert_eq!(daemon_backoff_secs(attempt), 15);
        }
        assert_eq!(effective_daemon_keepalive(0), 15);
        assert_eq!(effective_daemon_keepalive(20), 20);
    }

    #[tokio::test]
    async fn daemon_binds_local_port_immediately_and_releases_on_stop() {
        let daemon = PersistentTunnelDaemon::new(tokio::runtime::Handle::current());
        let probe = TcpListener::bind("127.0.0.1:0").await.expect("ephemeral");
        let free_port = probe.local_addr().expect("addr").port();
        drop(probe);

        let dir = std::env::temp_dir().join(format!("mt-daemon-{}", uuid::Uuid::new_v4()));
        let store = SshHostStore::load(dir.join("hosts.toml"), None);
        // Point to an unreachable localhost port so SSH transport enters Reconnecting while local
        // listener stays continuously bound!
        let mut host = SshHostProfile::new("tunnel-test", "127.0.0.1", "ops");
        host.port = 1;
        let mut rule = PortForwardRule::new_local("mysql-local", free_port, "127.0.0.1", 3306);
        rule.keep_alive = true;

        daemon
            .start_rule(host.clone(), rule.clone(), None, false, None, store.clone())
            .await
            .expect("start daemon rule");

        assert!(daemon.is_rule_active(&host.id, &rule.id));
        assert_eq!(daemon.active_rule_count(), 1);
        assert_eq!(daemon.active_host_count(), 1);

        // Local port must already be bound so duplicate bind fails immediately.
        assert!(TcpListener::bind(("127.0.0.1", free_port)).await.is_err());

        // Stopping the rule must immediately free the local port and tear down the host supervisor.
        daemon.stop_rule(&host.id, &rule.id).await;
        assert!(!daemon.is_rule_active(&host.id, &rule.id));
        assert_eq!(daemon.active_rule_count(), 0);
        assert!(TcpListener::bind(("127.0.0.1", free_port)).await.is_ok());
        let _ = std::fs::remove_dir_all(dir);
    }
}
