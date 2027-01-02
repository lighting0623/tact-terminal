pub mod containers;
pub mod context;
pub mod local;
#[cfg(windows)]
mod receipt;
pub mod ssh_env;

pub use containers::{
    CONTAINER_PROBE_CMD, ContainerSnapshot, DockerContainerInfo, K8sPodInfo,
    parse_container_probe_output,
};
pub use context::{FolderKind, PromptContextInfo, look_at_folder};
pub use local::{ShellOption, detect_available_shells, resolve_default_shell};

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use parking_lot::{Mutex, RwLock};
use term_completer::paths::short_path;
use term_completer::{CompletionEnv, Dialect, LocalCompletionEnv};
use term_core::{
    Block, BlockId, CommandSummary, LoginPromptState, ParsedSshCommand, PromptWatch,
    RemoteHookInstaller, TermLine, TerminalEngine, TerminalEvent, ViewportMode,
    inspect_ssh_login_output, is_warpifiable_subshell_command, parse_interactive_ssh_command,
};
use term_ssh::{
    CpuDeltaState, ExecOutput, RemoteMetrics, SftpClient, SshConnectOptions, SshConnection,
    SshHostProfile, SshHostStore, TunnelManager,
};
use tokio::sync::{broadcast, mpsc};
use uuid::Uuid;

use crate::local::LocalPtyHandle;
use crate::ssh_env::{SshCompletionEnv, UnattachedRemoteCompletionEnv};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionKind {
    Local,
    Ssh {
        profile_id: String,
        label: String,
        host: String,
        user: String,
    },
}

#[derive(Clone, Debug)]
pub enum SessionNotice {
    EngineEvent(TerminalEvent),
    /// Emitted when a user-typed `ssh ...` command in a local terminal gets Warpified,
    /// inviting the UI to attach a background SFTP + remote-completion sidecar!
    SshSidecarNeeded(ParsedSshCommand),
    Disconnected(String),
}

enum Transport {
    /// The installer serves shells nested in the local one; [`SshConnection`] has its own.
    Local(Arc<LocalPtyHandle>, Arc<Mutex<RemoteHookInstaller>>),
    Ssh(Arc<SshConnection>),
}

type SidecarSshSlot = Arc<RwLock<Option<(Arc<SshConnection>, String, Arc<dyn CompletionEnv>)>>>;

/// Shells get their blocks within a second of the login. After this one does without.
pub const BLOCK_MODE_PATIENCE: Duration = Duration::from_secs(6);

/// Thread-safe unified session wrapping either a local PTY (with optional live SSH
/// sidecar when the user types `ssh ...` directly) or a native multiplexed SSH tab.
pub struct TerminalSession {
    pub id: Uuid,
    pub kind: SessionKind,
    transport: Transport,
    engine: Arc<RwLock<TerminalEngine>>,
    /// Why there is no shell any more.
    end: Arc<OnceLock<String>>,
    is_in_menu: Arc<AtomicBool>,
    local_completion_env: Arc<dyn CompletionEnv>,
    /// Attached when a user types `ssh user@host` in a local terminal so SFTP and
    /// remote completions work identically to native SSH tabs!
    sidecar_ssh: SidecarSshSlot,
    ssh_hosts_fn: Arc<dyn Fn() -> Vec<(String, String)> + Send + Sync>,
    notice_tx: broadcast::Sender<SessionNotice>,
}

/// A session that is closed again if nobody takes it. Without that it would stay connected for good.
struct Unclaimed {
    session: Arc<TerminalSession>,
    is_claimed: bool,
}

impl Unclaimed {
    fn claim(mut self) -> Arc<TerminalSession> {
        self.is_claimed = true;
        Arc::clone(&self.session)
    }
}

impl Drop for Unclaimed {
    fn drop(&mut self) {
        if !self.is_claimed {
            self.session.close();
        }
    }
}

fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// Says that there is no shell any more, and that whatever was running in it is over.
fn report_end(
    engine: &RwLock<TerminalEngine>,
    end: &OnceLock<String>,
    notice_tx: &broadcast::Sender<SessionNotice>,
    reason: &str,
) {
    if end.set(reason.into()).is_err() {
        return;
    }
    if let Some(event) = engine.write().shell_ended() {
        let _ = notice_tx.send(SessionNotice::EngineEvent(event));
    }
    let _ = notice_tx.send(SessionNotice::Disconnected(reason.into()));
}

impl TerminalSession {
    pub fn spawn_local(
        cols: usize,
        rows: usize,
        initial_cwd: Option<PathBuf>,
        ssh_hosts_fn: impl Fn() -> Vec<(String, String)> + Send + Sync + 'static,
        rt: &tokio::runtime::Handle,
    ) -> Result<Arc<Self>> {
        Self::spawn_local_with_shell(cols, rows, initial_cwd, None, ssh_hosts_fn, rt)
    }

    pub fn spawn_local_with_shell(
        cols: usize,
        rows: usize,
        initial_cwd: Option<PathBuf>,
        preferred_shell: Option<String>,
        ssh_hosts_fn: impl Fn() -> Vec<(String, String)> + Send + Sync + 'static,
        rt: &tokio::runtime::Handle,
    ) -> Result<Arc<Self>> {
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let pty = Arc::new(LocalPtyHandle::spawn_with_shell(
            cols as u16,
            rows as u16,
            initial_cwd.clone(),
            preferred_shell.as_deref(),
            out_tx,
        )?);

        let hostname = std::env::var("HOST")
            .or_else(|_| std::env::var("HOSTNAME"))
            .or_else(|_| std::env::var("COMPUTERNAME"))
            .unwrap_or_else(|_| "local".to_string());

        let mut engine = TerminalEngine::new(cols, rows, hostname);
        if pty.hook_injected {
            engine.set_optimistic_blocks(true);
        }
        if cfg!(windows) {
            engine.set_in_windows_console();
        }
        let is_wsl = std::path::Path::new(&pty.shell_path)
            .file_stem()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("wsl"));
        if !is_wsl && let Some(cwd) = initial_cwd.or_else(dirs::home_dir) {
            engine.set_cwd(cwd.to_string_lossy().to_string());
        }

        let engine = Arc::new(RwLock::new(engine));
        let (notice_tx, _) = broadcast::channel(512);
        let sidecar_ssh: SidecarSshSlot = Arc::new(RwLock::new(None));

        // Safety net: if a customized shell profile prevents our injected hook from activating
        // within 2.5s, fall back to Classic mode with all captured boot output intact.
        if pty.hook_injected {
            let engine_fb = Arc::clone(&engine);
            let notice_fb = notice_tx.clone();
            rt.spawn(async move {
                tokio::time::sleep(Duration::from_millis(2500)).await;
                let fell_back = {
                    let mut eng = engine_fb.write();
                    if !eng.is_hooked() {
                        eng.set_optimistic_blocks(false);
                        true
                    } else {
                        false
                    }
                };
                if fell_back {
                    let _ =
                        notice_fb.send(SessionNotice::EngineEvent(TerminalEvent::OutputUpdated));
                }
            });
        }

        let hook = Arc::new(Mutex::new(RemoteHookInstaller::default()));
        let engine_bg = Arc::clone(&engine);
        let notice_bg = notice_tx.clone();
        let end = Arc::new(OnceLock::new());
        let end_bg = Arc::clone(&end);
        let pty_bg = Arc::clone(&pty);
        let sidecar_bg = Arc::clone(&sidecar_ssh);
        let hook_bg = Arc::clone(&hook);
        let type_later = move |pty: &Arc<LocalPtyHandle>, delay: Duration, bytes: Vec<u8>| {
            let pty = Arc::clone(pty);
            tokio::spawn(async move {
                tokio::time::sleep(delay).await;
                let _ = pty.write_bytes(&bytes);
            });
        };

        rt.spawn(async move {
            let mut warpified_block_id: Option<BlockId> = None;
            let mut pending_ssh_cmd: Option<ParsedSshCommand> = None;

            while let Some(bytes) = out_rx.recv().await {
                let (events, maybe_inject_warpify) = {
                    let mut eng = engine_bg.write();
                    let events = eng.feed_bytes(&bytes);
                    if eng.take_title_read() {
                        pty_bg.confirm_title();
                    }

                    // Inspect active running block for direct `ssh ...` / `sudo -i` / `docker exec -it`!
                    let mut inject = false;
                    if let Some(block) = eng.active_block() {
                        let bid = block.id;
                        let cmd = block.command.clone();
                        if warpified_block_id != Some(bid)
                            && is_warpifiable_subshell_command(&cmd)
                            && local::keeps_order(&eng)
                        {
                            let plain = block.plain_output();
                            if inspect_ssh_login_output(&plain)
                                == LoginPromptState::ShellPromptReady
                            {
                                warpified_block_id = Some(bid);
                                pending_ssh_cmd = parse_interactive_ssh_command(&cmd);
                                eng.expect_bootstrap_echo();
                                inject = true;
                            }
                        }
                    }
                    (events, inject)
                };

                if maybe_inject_warpify {
                    // Brief settle so any trailing prompt bytes finish printing first.
                    let request = hook_bg.lock().begin();
                    type_later(&pty_bg, Duration::from_millis(90), request);
                }
                if let Some(script) = hook_bg.lock().on_output(&bytes) {
                    type_later(&pty_bg, RemoteHookInstaller::SCRIPT_DELAY, script);
                }

                for ev in events {
                    match ev {
                        TerminalEvent::WriteBack(ref reply) => {
                            let _ = pty_bg.write_bytes(reply);
                            continue;
                        }
                        TerminalEvent::SubshellEntered {
                            ref spawning_command,
                            ..
                        } => {
                            let parsed = pending_ssh_cmd
                                .take()
                                .or_else(|| parse_interactive_ssh_command(spawning_command));
                            if sidecar_bg.read().is_none()
                                && let Some(ssh_target) = parsed
                            {
                                let _ = notice_bg.send(SessionNotice::SshSidecarNeeded(ssh_target));
                            }
                        }
                        TerminalEvent::SubshellExited { .. } => {
                            if let Some((conn, _, _)) = sidecar_bg.write().take() {
                                conn.close();
                            }
                            warpified_block_id = None;
                            pending_ssh_cmd = None;
                        }
                        _ => {}
                    }
                    let _ = notice_bg.send(SessionNotice::EngineEvent(ev));
                }
            }
            if let Some((conn, _, _)) = sidecar_bg.write().take() {
                conn.close();
            }
            report_end(&engine_bg, &end_bg, &notice_bg, "Shell 会话已结束");
        });

        let ssh_hosts_fn: Arc<dyn Fn() -> Vec<(String, String)> + Send + Sync> =
            Arc::new(ssh_hosts_fn);
        let hosts_for_local = Arc::clone(&ssh_hosts_fn);
        let local_completion_env =
            LocalCompletionEnv::new(&pty.shell_path, move || (hosts_for_local)());
        let local_completion_env: Arc<dyn CompletionEnv> = Arc::new(local_completion_env);

        Ok(Arc::new(Self {
            id: Uuid::new_v4(),
            kind: SessionKind::Local,
            transport: Transport::Local(pty, hook),
            engine,
            end,
            is_in_menu: Arc::default(),
            local_completion_env,
            sidecar_ssh,
            ssh_hosts_fn,
            notice_tx,
        }))
    }

    pub async fn connect_ssh(
        opts: SshConnectOptions,
        store: &SshHostStore,
        ssh_hosts_fn: impl Fn() -> Vec<(String, String)> + Send + Sync + 'static,
        rt: &tokio::runtime::Handle,
    ) -> Result<Arc<Self>> {
        Self::connect(Uuid::new_v4(), opts, store, Arc::new(ssh_hosts_fn), rt).await
    }

    async fn connect(
        id: Uuid,
        opts: SshConnectOptions,
        store: &SshHostStore,
        ssh_hosts_fn: Arc<dyn Fn() -> Vec<(String, String)> + Send + Sync>,
        rt: &tokio::runtime::Handle,
    ) -> Result<Arc<Self>> {
        let cols = opts.cols as usize;
        let rows = opts.rows as usize;
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Vec<u8>>();

        let conn = Arc::new(SshConnection::connect(opts.clone(), store, out_tx).await?);

        let mut engine =
            TerminalEngine::new_with_remote(cols, rows, opts.profile.name.clone(), true);
        engine.set_cwd(conn.remote_home.clone());
        let engine = Arc::new(RwLock::new(engine));
        let (notice_tx, _) = broadcast::channel(512);

        let engine_bg = Arc::clone(&engine);
        let notice_bg = notice_tx.clone();
        let end = Arc::new(OnceLock::new());
        let end_bg = Arc::clone(&end);
        let conn_bg = Arc::clone(&conn);
        let shows_menu = conn.shows_menu();
        let auto_warpify = opts.profile.auto_warpify;
        let is_in_menu = Arc::new(AtomicBool::new(shows_menu));
        let is_in_menu_bg = Arc::clone(&is_in_menu);
        rt.spawn(async move {
            let mut prompts = PromptWatch::default();
            // Whether the next shell comes right after the menu.
            let mut is_shell_new = true;
            let mut warpified_block_id: Option<BlockId> = None;
            while let Some(bytes) = out_rx.recv().await {
                let prompt = shows_menu.then(|| prompts.on_output(&bytes));
                let mut wants_blocks = false;
                let mut wants_nested_blocks = false;
                let events = {
                    let mut eng = engine_bg.write();
                    if prompt == Some(LoginPromptState::Menu) {
                        eng.leave_shell();
                        is_shell_new = true;
                        warpified_block_id = None;
                    }
                    let events = eng.feed_bytes(&bytes);
                    if prompt == Some(LoginPromptState::ShellPromptReady)
                        && std::mem::take(&mut is_shell_new)
                        && auto_warpify
                        && !eng.is_hooked()
                    {
                        eng.expect_bootstrap_echo();
                        wants_blocks = true;
                    } else if auto_warpify
                        && eng.is_hooked()
                        && let Some(block) = eng.active_block()
                    {
                        // Also Warpify nested `ssh ...`, `sudo -i`, `su`, `docker exec -it`,
                        // and `kubectl exec -it` launched inside an active SSH session.
                        let bid = block.id;
                        if warpified_block_id != Some(bid)
                            && is_warpifiable_subshell_command(&block.command)
                        {
                            let plain = block.plain_output();
                            if inspect_ssh_login_output(&plain)
                                == LoginPromptState::ShellPromptReady
                            {
                                warpified_block_id = Some(bid);
                                eng.expect_bootstrap_echo();
                                wants_nested_blocks = true;
                            }
                        }
                    }
                    events
                };
                if let Some(prompt) = prompt {
                    is_in_menu_bg.store(prompt == LoginPromptState::Menu, Ordering::Relaxed);
                }
                if wants_blocks {
                    let _ = conn_bg.install_hook();
                } else if wants_nested_blocks {
                    let conn_delayed = Arc::clone(&conn_bg);
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(90)).await;
                        let _ = conn_delayed.install_hook();
                    });
                }
                for ev in events {
                    if let TerminalEvent::WriteBack(ref reply) = ev {
                        let _ = conn_bg.write_bytes(reply);
                        continue;
                    }
                    let _ = notice_bg.send(SessionNotice::EngineEvent(ev));
                }
            }
            report_end(&engine_bg, &end_bg, &notice_bg, "SSH 连接已断开");
        });

        let hosts_for_ssh = Arc::clone(&ssh_hosts_fn);
        let completion_env: Arc<dyn CompletionEnv> =
            Arc::new(SshCompletionEnv::new(Arc::clone(&conn), move || {
                (hosts_for_ssh)()
            }));

        Ok(Arc::new(Self {
            id,
            kind: SessionKind::Ssh {
                profile_id: opts.profile.id.clone(),
                label: opts.profile.name.clone(),
                host: opts.profile.host.clone(),
                user: opts.profile.user.clone(),
            },
            transport: Transport::Ssh(conn),
            engine,
            end,
            is_in_menu,
            local_completion_env: completion_env,
            sidecar_ssh: Arc::new(RwLock::new(None)),
            ssh_hosts_fn,
            notice_tx,
        }))
    }

    /// Makes a new connection for a session that takes the place of this one under the same id. When it
    /// is returned its shell is ready for a command, in the folder that this one was in, and what was
    /// forwarded before is so again.
    pub async fn connect_again(
        &self,
        mut opts: SshConnectOptions,
        store: &SshHostStore,
        rt: &tokio::runtime::Handle,
    ) -> Result<Arc<Self>> {
        let has_blocks = self.is_hooked();
        let waits_for_blocks = has_blocks && opts.profile.auto_warpify;
        // What is chosen in a menu this time can be another host.
        let is_same_host = !self.is_behind_menu();
        let folder = self.engine.read().cwd_of_first_shell().map(Into::into);
        opts.start_in = folder.filter(|_| is_same_host);
        let tunnels = self.tunnels();
        if let Some(tunnels) = &tunnels {
            tunnels.pause().await;
        }
        let hosts = Arc::clone(&self.ssh_hosts_fn);
        let unclaimed = Unclaimed {
            session: Self::connect(self.id, opts, store, hosts, rt).await?,
            is_claimed: false,
        };
        let next = &unclaimed.session;
        if waits_for_blocks && is_same_host {
            next.wait_for_blocks(BLOCK_MODE_PATIENCE).await?;
        }
        if !has_blocks && is_same_host {
            // Shells that have no blocks can still tell where they are, and take this as it is typed.
            let folder = self.cwd();
            if folder != next.cwd() {
                let _ = next.execute_command(&format!("cd {}", shell_quote(&folder)));
            }
        }
        if let (Some(before), Some(tunnels)) = (tunnels, next.tunnels()) {
            tunnels.continue_from(&before).await;
        }
        Ok(unclaimed.claim())
    }

    /// Fails if the shell ends before it has blocks. Those it never gets are not waited for longer
    /// than `patience`.
    async fn wait_for_blocks(&self, patience: Duration) -> Result<()> {
        // First of all, so that nothing is missed between a look and the next notice.
        let mut notices = self.subscribe();
        let has_settled = async {
            while !self.is_hooked() {
                if let Some(reason) = self.end() {
                    bail!("登录成功，但是会话马上又结束了（{reason}）");
                }
                // Too many notices at once are no reason to stop.
                let _ = notices.recv().await;
            }
            Ok(())
        };
        let settled = tokio::time::timeout(patience, has_settled).await;
        settled.unwrap_or(Ok(()))
    }

    /// Goes on where another session has left off, whose connection is gone. Returns whether files
    /// were on their way.
    pub fn continue_from(&self, before: &Self) -> bool {
        let mut engine = self.engine.write();
        engine.continue_from(&mut before.engine.write());
        drop(engine);
        let (sftp, before) = (self.sftp(), before.sftp());
        sftp.zip(before)
            .is_some_and(|(sftp, before)| sftp.continue_from(&before))
    }

    /// Whether the user has ended the shell, for which nobody has to do anything.
    pub fn was_left(&self) -> bool {
        self.engine.read().was_left()
    }

    /// Why there is no shell any more, once that is so.
    pub fn end(&self) -> Option<&str> {
        self.end.get().map(String::as_str)
    }

    /// The connection is as good as gone, although nobody has said so.
    pub fn give_up(&self, reason: &str) {
        report_end(&self.engine, &self.end, &self.notice_tx, reason);
        self.close();
    }

    /// Attach a background SFTP + Exec sidecar to a local tab that entered SSH via `ssh ...`.
    pub fn attach_sidecar(&self, conn: Arc<SshConnection>) {
        let hosts_fn = Arc::clone(&self.ssh_hosts_fn);
        let attached_host = self.engine.read().host().to_string();
        let env: Arc<dyn CompletionEnv> =
            Arc::new(SshCompletionEnv::new(Arc::clone(&conn), move || {
                (hosts_fn)()
            }));
        *self.sidecar_ssh.write() = Some((conn, attached_host, env));
    }

    pub fn detach_sidecar(&self) {
        if let Some((conn, _, _)) = self.sidecar_ssh.write().take() {
            conn.close();
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<SessionNotice> {
        self.notice_tx.subscribe()
    }

    pub fn completion_env(&self) -> Arc<dyn CompletionEnv> {
        if let Some((_, attached_host, env)) = self.sidecar_ssh.read().as_ref() {
            let cur = self.engine.read().host().to_string();
            let short = |h: &str| h.split('.').next().unwrap_or(h).to_lowercase();
            if attached_host.is_empty() || cur.is_empty() || short(attached_host) == short(&cur) {
                return Arc::clone(env);
            }
            return Arc::new(UnattachedRemoteCompletionEnv::new(Arc::clone(
                &self.ssh_hosts_fn,
            )));
        }
        if self.engine.read().is_on_another_host() || self.is_behind_menu() {
            return Arc::new(UnattachedRemoteCompletionEnv::new(Arc::clone(
                &self.ssh_hosts_fn,
            )));
        }
        Arc::clone(&self.local_completion_env)
    }

    /// How the shell reads what is typed into it.
    pub fn dialect(&self) -> Dialect {
        // On a host, and in a container, it is one from Unix, whatever it has been started from.
        match self.engine.read().is_remote_active() {
            true => Dialect::Posix,
            false => self.completion_env().dialect(),
        }
    }

    pub fn sftp(&self) -> Option<Arc<SftpClient>> {
        match &self.transport {
            Transport::Ssh(conn) => conn.sftp.clone(),
            Transport::Local(..) => self
                .sidecar_ssh
                .read()
                .as_ref()
                .and_then(|(conn, _, _)| conn.sftp.clone()),
        }
    }

    pub fn ssh_connection(&self) -> Option<Arc<SshConnection>> {
        match &self.transport {
            Transport::Ssh(conn) => Some(Arc::clone(conn)),
            Transport::Local(..) => self
                .sidecar_ssh
                .read()
                .as_ref()
                .map(|(conn, _, _)| Arc::clone(conn)),
        }
    }

    pub fn ssh_profile(&self) -> Option<SshHostProfile> {
        self.ssh_connection().map(|c| c.profile.clone())
    }

    pub fn tunnels(&self) -> Option<Arc<TunnelManager>> {
        self.ssh_connection().map(|c| Arc::clone(&c.tunnels))
    }

    /// The host keeps a record of every command that is run beside the shell, as JumpServer does.
    /// Only the user may be the reason for one there.
    pub fn is_recorded(&self) -> bool {
        self.ssh_connection()
            .is_some_and(|conn| conn.is_jumpserver())
    }

    /// JumpServer's menu is waiting for a choice, so there is no shell that could be told anything.
    pub fn is_in_menu(&self) -> bool {
        self.is_in_menu.load(Ordering::Relaxed)
    }

    /// Only its terminal gets to the host, because the user has gone there from a menu.
    pub fn is_behind_menu(&self) -> bool {
        self.ssh_connection().is_some_and(|conn| conn.shows_menu())
    }

    /// Sample lightweight CPU/RAM/Load/Disk/Net telemetry for SSH sessions.
    pub async fn sample_remote_metrics(
        &self,
        state: &mut CpuDeltaState,
        include_details: bool,
    ) -> Option<RemoteMetrics> {
        let conn = self.ssh_connection()?;
        conn.sample_metrics(state, include_details).await
    }

    /// Asynchronously collect Warp-style Git diff stats + branch + Python/Node/K8s context
    /// for both local and SSH sessions! `None` if the host has not answered.
    pub async fn probe_prompt_context(&self) -> Option<PromptContextInfo> {
        let cwd = self.cwd();
        if let Some(conn) = self.ssh_connection() {
            context::probe_ssh_context(&conn, &cwd).await
        } else {
            Some(context::probe_local_context(&cwd).await)
        }
    }

    /// What [`Self::run_mcp_command`] has its commands read by. On this computer it asks no session,
    /// whatever runs in there.
    pub fn mcp_dialect(&self) -> Dialect {
        match self.ssh_connection() {
            None if cfg!(windows) => Dialect::PowerShell,
            _ => Dialect::Posix,
        }
    }

    /// Execute a command on behalf of an MCP AI Agent and immediately render the result as a
    /// live Warp Block inside this session's viewport!
    pub async fn run_mcp_command(
        &self,
        command: &str,
        cwd_override: Option<&str>,
        timeout: Duration,
    ) -> Result<(BlockId, ExecOutput, u64)> {
        let effective_cwd = cwd_override
            .filter(|s| !s.trim().is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| self.cwd());
        let started = Instant::now();

        let exec_out = if let Some(conn) = self.ssh_connection() {
            conn.exec_capture(command, &effective_cwd, timeout).await?
        } else if self.engine.read().is_on_another_host() {
            // It would run on this computer, which is not the one that the window shows.
            bail!("这个窗口登录在另一台机器上，但 Tact 没有连到那里，所以命令没有执行");
        } else {
            #[cfg(windows)]
            let mut proc = term_completer::powershell(command);
            #[cfg(not(windows))]
            let mut proc = {
                let mut c = tokio::process::Command::new("/bin/sh");
                c.arg("-c").arg(command);
                c
            };
            let fut = proc.current_dir(&effective_cwd).output();
            let output = tokio::time::timeout(timeout, fut)
                .await
                .map_err(|_| anyhow::anyhow!("local command timed out"))??;
            ExecOutput {
                stdout: String::from_utf8_lossy(&output.stdout).to_string(),
                stderr: String::from_utf8_lossy(&output.stderr).to_string(),
                exit_code: output.status.code().unwrap_or(-1),
            }
        };

        let duration_ms = started.elapsed().as_millis() as u64;
        let combined = if exec_out.stderr.is_empty() {
            exec_out.stdout.clone()
        } else if exec_out.stdout.is_empty() {
            exec_out.stderr.clone()
        } else {
            format!("{}\n{}", exec_out.stdout.trim_end(), exec_out.stderr)
        };

        let block_id = self.engine.write().push_synthetic_block(
            command.to_string(),
            effective_cwd,
            &combined,
            exec_out.exit_code,
            duration_ms,
        );
        let _ = self
            .notice_tx
            .send(SessionNotice::EngineEvent(TerminalEvent::OutputUpdated));
        Ok((block_id, exec_out, duration_ms))
    }

    /// True if this tab was opened natively over SSH (as opposed to a local PTY running `ssh`).
    pub fn is_native_ssh(&self) -> bool {
        matches!(self.kind, SessionKind::Ssh { .. })
    }

    /// True if this tab is a native SSH tab OR currently inside a Warpified remote SSH subshell.
    pub fn is_ssh(&self) -> bool {
        matches!(self.kind, SessionKind::Ssh { .. }) || self.engine.read().is_remote_active()
    }

    /// True when the active shell inside this session has moved onto another machine/container
    /// than the session originally started on.
    pub fn is_on_another_host(&self) -> bool {
        self.engine.read().is_on_another_host()
    }

    pub fn has_sftp(&self) -> bool {
        self.sftp().is_some()
    }

    /// What the history of commands and folders is kept under.
    pub fn host_key(&self) -> String {
        match &self.kind {
            // Many hosts can be reached through one menu, and what was done on one of them is not
            // meant for the others.
            SessionKind::Ssh { label, .. } if self.is_behind_menu() => {
                let eng = self.engine.read();
                match eng.is_hooked() {
                    true => format!("{label}/{}", eng.host()),
                    false => label.clone(),
                }
            }
            SessionKind::Ssh { label, .. } => {
                let eng = self.engine.read();
                if eng.is_on_another_host() {
                    format!("{label}/{}", eng.host())
                } else {
                    label.clone()
                }
            }
            SessionKind::Local => {
                if let Some((conn, attached_host, _)) = self.sidecar_ssh.read().as_ref() {
                    let cur = self.engine.read().host().to_string();
                    let short = |h: &str| h.split('.').next().unwrap_or(h).to_lowercase();
                    if attached_host.is_empty()
                        || cur.is_empty()
                        || short(attached_host) == short(&cur)
                    {
                        return conn.profile.name.clone();
                    }
                    return format!("{}/{cur}", conn.profile.name);
                }
                let eng = self.engine.read();
                if eng.is_remote_active() {
                    let h = eng.host();
                    if !h.is_empty() && h != "local" {
                        h.to_string()
                    } else {
                        "remote".to_string()
                    }
                } else {
                    "local".to_string()
                }
            }
        }
    }

    /// The program that runs on this computer, such as `zsh`. A host is asked for nothing.
    pub fn shell_name(&self) -> Option<&str> {
        let Transport::Local(pty, _) = &self.transport else {
            return None;
        };
        std::path::Path::new(&pty.shell_path).file_stem()?.to_str()
    }

    pub fn title_label(&self) -> String {
        match &self.kind {
            SessionKind::Local => {
                let eng = self.engine.read();
                if eng.is_remote_active() {
                    let h = eng.host();
                    let u = eng.user();
                    if u.is_empty() {
                        h.to_string()
                    } else {
                        format!("{u}@{h}")
                    }
                } else {
                    let home = self.local_completion_env.home_dir();
                    short_path(eng.cwd(), &home)
                }
            }
            SessionKind::Ssh { label, .. } => label.clone(),
        }
    }

    pub fn execute_command(&self, command: &str) -> Result<()> {
        let trimmed = command.trim_end_matches('\r');
        if trimmed.is_empty() {
            return Ok(());
        }
        let (use_bracketed, is_line_empty) = {
            let mut engine = self.engine.write();
            // Remember the user's exact typed command so alias-expanded `$BASH_COMMAND`
            // (like `ls` -> `ls --color=auto`) does not leak into the Warp Block header.
            engine.record_submitted_command(trimmed);
            let is_paste = trimmed.contains(['\n', '\t']) && engine.bracketed_paste();
            (is_paste, !engine.forget_typed())
        };
        let mut payload = Vec::with_capacity(trimmed.len() + 16);
        if !is_line_empty {
            payload.push(0x15); // ⌃U
        }
        if use_bracketed {
            payload.extend_from_slice(b"\x1b[200~");
            payload.extend_from_slice(trimmed.as_bytes());
            payload.extend_from_slice(b"\x1b[201~\r");
        } else {
            // As a key, a tab would complete the word before it. After ⌃V it is one like any other.
            let tab = match &self.transport {
                // PowerShell pastes with that key.
                Transport::Local(..) if cfg!(windows) => " ",
                _ => "\x16\t",
            };
            payload.extend_from_slice(trimmed.replace('\t', tab).as_bytes());
            payload.push(b'\r');
        }
        self.write_raw(&payload)
    }

    pub fn write_raw(&self, bytes: &[u8]) -> Result<()> {
        self.engine.write().note_typed(bytes);
        match &self.transport {
            Transport::Local(pty, _) => pty.write_bytes(bytes),
            Transport::Ssh(conn) => conn.write_bytes(bytes),
        }
    }

    pub fn send_interrupt(&self) -> Result<()> {
        self.write_raw(&[0x03])
    }

    /// Ask the shell to switch to blocks. Nothing happens in shells other than bash and zsh.
    pub fn send_warpify_hook(&self) -> Result<()> {
        self.engine.write().expect_bootstrap_echo();
        match &self.transport {
            Transport::Local(pty, hook) => pty.write_bytes(&hook.lock().begin()),
            Transport::Ssh(conn) => conn.install_hook(),
        }
    }

    pub fn resize(&self, cols: usize, rows: usize) -> Result<()> {
        self.engine.write().resize(cols, rows);
        match &self.transport {
            Transport::Local(pty, _) => pty.resize(cols as u16, rows as u16),
            Transport::Ssh(conn) => conn.resize(cols as u32, rows as u32),
        }
    }

    pub fn close(&self) {
        self.detach_sidecar();
        match &self.transport {
            Transport::Local(pty, _) => pty.kill(),
            Transport::Ssh(conn) => conn.close(),
        }
    }

    pub fn viewport_mode(&self) -> ViewportMode {
        self.engine.read().viewport_mode()
    }

    pub fn is_command_running(&self) -> bool {
        self.engine.read().is_command_running()
    }

    pub fn running_block_id(&self) -> Option<BlockId> {
        self.engine.read().active_block().map(|b| b.id)
    }

    pub fn is_hooked(&self) -> bool {
        self.engine.read().is_hooked()
    }

    pub fn app_cursor_keys(&self) -> bool {
        self.engine.read().app_cursor_keys()
    }

    pub fn set_force_classic(&self, classic: bool) {
        self.engine.write().set_force_classic(classic);
    }

    pub fn cwd(&self) -> String {
        self.engine.read().cwd().to_string()
    }

    pub fn git_branch(&self) -> Option<String> {
        self.engine.read().git_branch().map(ToOwned::to_owned)
    }

    pub fn user(&self) -> String {
        self.engine.read().user().to_string()
    }

    pub fn host(&self) -> String {
        self.engine.read().host().to_string()
    }

    pub fn blocks_snapshot(&self) -> Vec<Block> {
        let engine = self.engine.read();
        engine.blocks().iter().map(Block::snapshot).collect()
    }

    pub fn block(&self, id: BlockId) -> Option<Block> {
        let engine = self.engine.read();
        let block = engine.blocks().iter().find(|block| block.id == id);
        block.map(Block::snapshot)
    }

    /// The command that is running, or the last one.
    pub fn last_command(&self) -> Option<CommandSummary> {
        self.engine.read().blocks().last().map(Block::summary)
    }

    /// The latest block that `is_it` holds for.
    pub fn find_block(&self, is_it: impl Fn(&Block) -> bool) -> Option<BlockId> {
        let engine = self.engine.read();
        let found = engine.blocks().iter().rev().find(|block| is_it(block));
        found.map(|block| block.id)
    }

    /// See [`TerminalEngine::commands_so_far`].
    pub fn commands_so_far(&self) -> u64 {
        self.engine.read().commands_so_far()
    }

    /// See [`TerminalEngine::prompts_so_far`].
    pub fn prompts_so_far(&self) -> u64 {
        self.engine.read().prompts_so_far()
    }

    /// Since when the command that is running has been among the others on screen.
    pub fn running_since(&self) -> Option<Instant> {
        self.engine.read().active_block().map(|b| b.shown_since)
    }

    pub fn alt_screen_snapshot(&self) -> (Vec<TermLine>, (usize, usize, bool)) {
        let eng = self.engine.read();
        (eng.alt_screen_lines(), eng.alt_cursor())
    }

    pub fn classic_snapshot(&self) -> (Vec<TermLine>, (usize, usize, bool)) {
        self.engine.read().classic_view()
    }

    pub fn clear_blocks(&self) {
        self.engine.write().clear_blocks();
    }

    pub fn toggle_block_collapsed(&self, id: BlockId) {
        self.engine.write().toggle_block_collapsed(id);
    }

    pub fn toggle_block_bookmark(&self, id: BlockId) {
        self.engine.write().toggle_block_bookmark(id);
    }

    /// Lightweight on-demand probe for running Docker containers & Kubernetes pods
    /// on either a local shell or a connected SSH host.
    pub async fn probe_containers(&self) -> ContainerSnapshot {
        if let Some(conn) = self.ssh_connection() {
            if let Ok(out) = conn
                .exec_capture(CONTAINER_PROBE_CMD, "", Duration::from_secs(5))
                .await
            {
                return parse_container_probe_output(&out.stdout);
            }
            return ContainerSnapshot::default();
        }
        #[cfg(not(windows))]
        {
            let res = tokio::time::timeout(
                Duration::from_secs(5),
                tokio::process::Command::new("sh")
                    .args(["-c", CONTAINER_PROBE_CMD])
                    .output(),
            )
            .await;
            match res {
                Ok(Ok(out)) => {
                    let text = String::from_utf8_lossy(&out.stdout);
                    parse_container_probe_output(&text)
                }
                _ => ContainerSnapshot::default(),
            }
        }
        #[cfg(windows)]
        {
            let mut combined = String::new();
            if let Ok(Ok(out)) = tokio::time::timeout(
                Duration::from_secs(4),
                tokio::process::Command::new("docker")
                    .args([
                        "ps",
                        "-a",
                        "--format",
                        "__DOCKER__\t{{.ID}}\t{{.Names}}\t{{.Image}}\t{{.Status}}\t{{.State}}",
                    ])
                    .creation_flags(0x0800_0000)
                    .output(),
            )
            .await
                && out.status.success()
            {
                combined.push_str(&String::from_utf8_lossy(&out.stdout));
                combined.push('\n');
            }
            if let Ok(Ok(out)) = tokio::time::timeout(
                Duration::from_secs(4),
                tokio::process::Command::new("kubectl")
                    .args([
                        "get",
                        "pods",
                        "-A",
                        "--no-headers",
                        "-o",
                        "custom-columns=NS:.metadata.namespace,NAME:.metadata.name,PHASE:.status.phase,READY:.status.containerStatuses[0].ready,NODE:.spec.nodeName",
                    ])
                    .creation_flags(0x0800_0000)
                    .output(),
            )
            .await
                && out.status.success()
            {
                for line in String::from_utf8_lossy(&out.stdout).lines() {
                    let trimmed = line.trim();
                    if !trimmed.is_empty() {
                        combined.push_str("__K8S__\t");
                        combined.push_str(trimmed);
                        combined.push('\n');
                    }
                }
            }
            parse_container_probe_output(&combined)
        }
    }

    /// Active SSH liveness probe fired right after system sleep/wake to detect dead half-open sockets immediately.
    pub async fn ping_ssh_alive(&self) -> bool {
        let Some(conn) = self.ssh_connection() else {
            return true;
        };
        // The network takes a moment when the computer has just woken up.
        conn.is_alive(Duration::from_secs(10)).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn real_local_shell_emits_hook_and_creates_block() {
        let session = TerminalSession::spawn_local(
            100,
            30,
            Some(std::env::temp_dir()),
            std::vec::Vec::new,
            &tokio::runtime::Handle::current(),
        )
        .expect("spawn local shell");

        let mut rx = session.subscribe();

        let hooked = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if session.is_hooked() {
                    return true;
                }
                match rx.recv().await {
                    Ok(SessionNotice::EngineEvent(TerminalEvent::HookInitialized { .. }))
                    | Ok(SessionNotice::EngineEvent(TerminalEvent::CwdChanged { .. })) => {
                        if session.is_hooked() {
                            return true;
                        }
                    }
                    Ok(_) => {}
                    Err(_) => return false,
                }
            }
        })
        .await
        .unwrap_or(false);

        assert!(hooked, "local shell should activate OSC 9999 hooks");

        session
            .execute_command("echo warp_block_ok_42")
            .expect("execute command");

        let finished = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let blocks = session.blocks_snapshot();
                if let Some(b) = blocks
                    .iter()
                    .find(|b| b.command.contains("warp_block_ok_42") && !b.status.is_running())
                {
                    return Some(b.clone());
                }
                let _ = rx.recv().await;
            }
        })
        .await
        .ok()
        .flatten();

        session.close();

        let block = finished.expect("should finish command block");
        assert_eq!(block.status.exit_code(), Some(0));
        assert!(
            block.plain_output().contains("warp_block_ok_42"),
            "unexpected output: {:?}",
            block.plain_output()
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn real_bash_subshell_auto_warpifies_creates_blocks_and_exits() {
        let session = TerminalSession::spawn_local(
            100,
            30,
            Some(std::env::temp_dir()),
            Vec::new,
            &tokio::runtime::Handle::current(),
        )
        .expect("spawn local shell");

        let mut rx = session.subscribe();

        // Wait for outer zsh hook init.
        let hooked = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if session.is_hooked() {
                    return true;
                }
                let _ = rx.recv().await;
            }
        })
        .await
        .unwrap_or(false);
        assert!(hooked);

        // Start a real interactive nested `bash --norc -i` (same code path as direct `ssh`!).
        session
            .execute_command("bash --norc -i")
            .expect("launch nested bash");

        // Wait for automatic Warpify to detect bash's `$` prompt, inject our hook, finish the parent block, and enter remote mode!
        let entered = tokio::time::timeout(Duration::from_secs(6), async {
            loop {
                if session.is_ssh() && !session.is_command_running() {
                    return true;
                }
                let _ = rx.recv().await;
            }
        })
        .await
        .unwrap_or(false);
        assert!(
            entered,
            "nested interactive bash should auto-warpify and unlock input! blocks={:?}",
            session
                .blocks_snapshot()
                .iter()
                .map(|b| (&b.command, &b.status, b.plain_output()))
                .collect::<Vec<_>>()
        );

        // Execute a command INSIDE the auto-warpified bash subshell and verify it forms its own remote Block!
        session
            .execute_command("echo subshell_block_ok_99")
            .expect("run inside subshell");

        let child_block =
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    if let Some(b) = session.blocks_snapshot().into_iter().find(|b| {
                        b.command.contains("subshell_block_ok_99") && !b.status.is_running()
                    }) {
                        return Some(b);
                    }
                    let _ = rx.recv().await;
                }
            })
            .await
            .ok()
            .flatten()
            .expect("nested bash command should produce a completed block");

        assert!(child_block.is_remote);
        assert!(
            child_block.plain_output().contains("subshell_block_ok_99"),
            "unexpected child output: {:?}",
            child_block.plain_output()
        );

        // Exit nested bash and confirm session returns cleanly to local mode.
        session.execute_command("exit").expect("exit subshell");
        let exited = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if !session.is_ssh() && !session.is_command_running() {
                    return true;
                }
                let _ = rx.recv().await;
            }
        })
        .await
        .unwrap_or(false);
        session.close();
        assert!(exited, "exiting subshell should return to local mode");
    }

    /// Wait up to ten seconds for `done`, checking again whenever the session reports something.
    async fn wait_until(
        session: &TerminalSession,
        done: impl Fn(&TerminalSession) -> bool,
    ) -> bool {
        let mut rx = session.subscribe();
        tokio::time::timeout(Duration::from_secs(10), async {
            while !done(session) {
                let _ = tokio::time::timeout(Duration::from_millis(100), rx.recv()).await;
            }
        })
        .await
        .is_ok()
    }

    #[cfg(unix)]
    async fn hooked_local_session() -> Arc<TerminalSession> {
        let session = TerminalSession::spawn_local(
            100,
            30,
            Some(std::env::temp_dir()),
            Vec::new,
            &tokio::runtime::Handle::current(),
        )
        .expect("spawn local shell");
        assert!(wait_until(&session, |s| s.is_hooked()).await);
        session
    }

    #[cfg(unix)]
    fn output_of_running_block(session: &TerminalSession) -> String {
        session
            .blocks_snapshot()
            .last()
            .map(|b| b.plain_output())
            .unwrap_or_default()
    }

    /// Also when the app was started from the Finder, which does not say how text is encoded.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn chinese_can_be_typed_in_bash() {
        let session = TerminalSession::spawn_local_with_shell(
            100,
            30,
            Some(std::env::temp_dir()),
            Some("/bin/bash".to_string()),
            Vec::new,
            &tokio::runtime::Handle::current(),
        )
        .expect("spawn bash");
        assert!(wait_until(&session, |s| s.is_hooked()).await);
        session.execute_command("echo '你好，世界'").expect("run");
        let is_done = |s: &TerminalSession| {
            let last = s.blocks_snapshot().pop();
            last.is_some_and(|b| !b.status.is_running())
        };
        let is_done = wait_until(&session, is_done).await;
        let output = output_of_running_block(&session);
        session.close();
        assert!(is_done, "{output}");
        assert_eq!(output, "你好，世界");
    }

    /// Goes through the shells that are installed on this computer. Not WSL: where there is no Linux yet,
    /// it installs one at the next key.
    #[cfg(windows)]
    #[tokio::test]
    async fn every_shell_of_windows_runs_and_ends() {
        for shell in local::detect_available_shells() {
            if shell.path.ends_with("wsl.exe") {
                continue;
            }
            let name = shell.label;
            let session = TerminalSession::spawn_local_with_shell(
                100,
                30,
                Some(PathBuf::from(r"C:\Windows")),
                Some(shell.path),
                Vec::new,
                &tokio::runtime::Handle::current(),
            )
            .expect(&name);
            let Transport::Local(pty, _) = &session.transport else {
                unreachable!()
            };
            if pty.hook_injected {
                assert!(wait_until(&session, |s| s.is_hooked()).await, "{name}");
                let command = "echo one; cd System32; echo two";
                session.execute_command(command).expect(&name);
                let is_done = |s: &TerminalSession| {
                    let last = s.blocks_snapshot().pop();
                    last.is_some_and(|b| b.command == command && !b.status.is_running())
                };
                assert!(wait_until(&session, is_done).await, "{name}");
                let block = session.blocks_snapshot().pop().expect(&name);
                assert_eq!(block.plain_output().trim(), "one\ntwo", "{name}");
                assert_eq!(session.cwd(), r"C:\Windows\System32", "{name}");

                let utf8_cmd = "echo \"你好，世界\"";
                session.execute_command(utf8_cmd).expect(&name);
                let utf8_done = |s: &TerminalSession| {
                    let last = s.blocks_snapshot().pop();
                    last.is_some_and(|b| b.command == utf8_cmd && !b.status.is_running())
                };
                assert!(wait_until(&session, utf8_done).await, "{name} utf8");
                let utf8_block = session.blocks_snapshot().pop().expect(&name);
                assert_eq!(
                    utf8_block.plain_output().trim(),
                    "你好，世界",
                    "{name} utf8"
                );

                // One right after the other, and with a program that PowerShell keeps the title for.
                let count = session.blocks_snapshot().len();
                for n in 0..12 {
                    let command = format!("echo {n}; where.exe cmd.exe; echo end{n}");
                    session.execute_command(&command).expect(&name);
                    let is_done = |s: &TerminalSession| {
                        let last = s.blocks_snapshot().pop();
                        last.is_some_and(|b| b.command == command && !b.status.is_running())
                    };
                    assert!(wait_until(&session, is_done).await, "{name} {n}");
                    let blocks = session.blocks_snapshot();
                    let output = blocks.last().map(|b| b.plain_output()).unwrap_or_default();
                    let is_whole = output.starts_with(&format!("{n}\n"))
                        && output.to_lowercase().contains(r"system32\cmd.exe")
                        && output.trim_end().ends_with(&format!("\nend{n}"));
                    assert!(is_whole, "{name} {n}: {output:?}");
                    assert_eq!(blocks.len(), count + n + 1, "{name} {n}");
                }
                session.execute_command("exit").expect(&name);
            } else {
                session.write_raw(b"exit\r").expect(&name);
            }
            assert!(wait_until(&session, |s| s.end().is_some()).await, "{name}");
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn wsl_runs_blocks_in_linux_home_without_spurious_systemd_blocks() {
        if !local::wsl_has_distro() {
            return;
        }
        let session = TerminalSession::spawn_local_with_shell(
            100,
            30,
            dirs::home_dir(),
            Some("wsl.exe".to_string()),
            Vec::new,
            &tokio::runtime::Handle::current(),
        )
        .expect("spawn wsl");
        assert!(wait_until(&session, |s| s.is_hooked()).await, "wsl hooked");
        assert!(
            session.cwd().starts_with('/') && !session.cwd().starts_with("/mnt/"),
            "expected Linux $HOME cwd in WSL, got {}",
            session.cwd()
        );

        let cmd = "echo \"你好 WSL ✓\"";
        session.execute_command(cmd).expect("run in wsl");
        let done = |s: &TerminalSession| {
            let last = s.blocks_snapshot().pop();
            last.is_some_and(|b| b.command == cmd && !b.status.is_running())
        };
        assert!(wait_until(&session, done).await, "wsl command finished");
        // Settle briefly to verify systemd `PROMPT_COMMAND` array never opens a spurious block afterwards!
        tokio::time::sleep(Duration::from_millis(300)).await;
        let blocks = session.blocks_snapshot();
        assert_eq!(blocks.len(), 1, "unexpected extra blocks: {blocks:?}");
        assert_eq!(blocks[0].command, cmd);
        assert_eq!(blocks[0].plain_output().trim(), "你好 WSL ✓");
        assert!(!session.is_command_running());

        session.execute_command("exit").expect("exit wsl");
        assert!(wait_until(&session, |s| s.end().is_some()).await);
    }

    /// What is typed while a command is running can be gone when it is done, if nobody takes care of
    /// it. Or it is run together with the next command.
    #[cfg(unix)]
    #[tokio::test]
    async fn what_was_typed_ahead_is_not_lost_nor_run() {
        for shell in ["zsh -f -i", "bash --norc -i"] {
            let session = hooked_local_session().await;
            session.execute_command(shell).expect("launch a shell");
            assert!(wait_until(&session, |s| s.is_ssh() && !s.is_command_running()).await);

            let mut notices = session.subscribe();
            session.execute_command("sleep 0.6").expect("run");
            assert!(wait_until(&session, |s| s.is_command_running()).await);
            session.write_raw(b"echo ahead").expect("type");
            let typed = tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    let event = match notices.recv().await {
                        Ok(SessionNotice::EngineEvent(event)) => event,
                        _ => continue,
                    };
                    if let TerminalEvent::TypedAhead(text) = event {
                        return text;
                    }
                }
            })
            .await;
            assert_eq!(typed.as_deref(), Ok("echo ahead"), "{shell}");

            session.execute_command("echo next").expect("run");
            let is_done = |s: &TerminalSession| {
                let last = s.blocks_snapshot().pop();
                last.is_some_and(|b| b.command == "echo next" && !b.status.is_running())
            };
            assert!(wait_until(&session, is_done).await, "{shell}");
            let output = output_of_running_block(&session);
            session.close();
            assert_eq!(output, "next", "{shell}");
        }
    }

    /// Text that was copied from somewhere can have tabs in it. Those are not to complete anything.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_tab_in_a_command_is_not_a_key() {
        for shell in ["zsh -f -i", "bash --norc -i"] {
            let session = hooked_local_session().await;
            session.execute_command(shell).expect("launch a shell");
            assert!(wait_until(&session, |s| s.is_ssh() && !s.is_command_running()).await);
            // It says that it is ready just before it begins to read its line.
            tokio::time::sleep(Duration::from_millis(400)).await;

            let command = "printf '<%s>' a\tb 'c\td'";
            session.execute_command(command).expect("run");
            let is_done = |s: &TerminalSession| {
                let last = s.blocks_snapshot().pop();
                last.is_some_and(|b| b.command.starts_with("printf") && !b.status.is_running())
            };
            assert!(wait_until(&session, is_done).await, "{shell}");
            let block = session.blocks_snapshot().pop().expect("it is done");
            session.close();
            let lines: Vec<_> = block.output_lines();
            let copied: Vec<_> = lines.iter().map(|l| l.copied_text(0..100)).collect();
            assert_eq!(copied, ["<a><b><c\td>"], "{shell}");
        }
    }

    /// Without a connection of its own to the host that the window shows, a command of an AI would run
    /// on this computer instead.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_command_of_an_ai_never_runs_on_the_wrong_computer() {
        let session = hooked_local_session().await;
        let ask = async || {
            let answer = session.run_mcp_command("echo here", None, Duration::from_secs(5));
            answer.await.map(|(_, output, _)| output.stdout)
        };
        assert_eq!(ask().await.expect("this computer"), "here\n");

        session.execute_command("bash --norc -i").expect("run");
        assert!(wait_until(&session, |s| s.is_ssh() && !s.is_command_running()).await);
        assert_eq!(ask().await.expect("still this one"), "here\n");

        let login = r"printf '\033]9999;init;bash;/tmp;root;db-01;;remote\007'";
        session.execute_command(login).expect("run");
        assert!(wait_until(&session, |s| s.engine.read().is_on_another_host()).await);
        assert!(ask().await.is_err());
        // Completion environment must also stop exposing this computer's local filesystem and $HOME!
        let env = session.completion_env();
        assert_eq!(env.home_dir(), "");
        assert!(!env.knows_commands());
        assert!(env.list_dir("/tmp").await.is_err());
        assert_eq!(session.host_key(), "db-01");
        session.close();
    }

    /// The window says that the shell is gone. Nothing can be running in it then.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_shell_that_ends_takes_its_command_with_it() {
        let session = hooked_local_session().await;
        session.execute_command("exit").expect("run");
        let has_ended = |s: &TerminalSession| {
            let last = s.last_command();
            last.is_some_and(|c| c.command == "exit" && c.status.exit_code() == Some(0))
        };
        assert!(wait_until(&session, has_ended).await);
        assert!(!session.is_command_running());
    }

    /// dash has no line editor. The hook script used to be typed at its prompt in one long line,
    /// which jammed the terminal's line buffer: the shell never reacted to anything again.
    #[cfg(unix)]
    #[tokio::test]
    async fn dash_keeps_working_after_being_asked_for_blocks() {
        if !std::path::Path::new("/bin/dash").exists() {
            return;
        }
        let session = hooked_local_session().await;
        session
            .execute_command("PS1='dash> ' /bin/dash -i")
            .expect("launch dash");
        assert!(wait_until(&session, |s| output_of_running_block(s).contains("dash>")).await);

        session.send_warpify_hook().expect("ask for blocks");
        session
            .write_raw(b"echo still_alive_$((40 + 2))\n")
            .expect("type a command");
        let answered = wait_until(&session, |s| {
            output_of_running_block(s).contains("still_alive_42")
        })
        .await;
        let output = output_of_running_block(&session);
        session.close();

        assert!(answered, "dash stopped reacting: {output:?}");
        assert!(!output.contains("__MT_"), "echo left behind: {output:?}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn nested_zsh_switches_to_blocks_without_leaving_traces() {
        if !std::path::Path::new("/bin/zsh").exists() {
            return;
        }
        let session = hooked_local_session().await;
        session.execute_command("zsh -f -i").expect("launch zsh");
        let entered = wait_until(&session, |s| s.is_ssh() && !s.is_command_running()).await;
        let login = output_of_running_block(&session);
        assert!(entered, "nested zsh did not switch to blocks: {login:?}");
        assert!(
            !login.contains("__MT_") && !login.contains("base64"),
            "{login:?}"
        );

        session
            .execute_command("echo nested_$((40 + 2))")
            .expect("run in zsh");
        let ran = wait_until(&session, |s| {
            s.blocks_snapshot().last().is_some_and(|b| {
                b.is_remote && !b.status.is_running() && b.plain_output().contains("nested_42")
            })
        })
        .await;
        assert!(ran);

        // zsh marks it when the line break at the end is missing.
        let command = "printf 'no end'";
        session.execute_command(command).expect("run in zsh");
        let is_done = |s: &TerminalSession| {
            let last = s.blocks_snapshot().pop();
            last.is_some_and(|b| b.command == command && !b.status.is_running())
        };
        assert!(wait_until(&session, is_done).await);
        let output = output_of_running_block(&session);
        session.close();
        assert_eq!(output, "no end");
    }
}
