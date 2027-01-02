use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use async_trait::async_trait;
use parking_lot::Mutex;
use term_completer::{CompletionEnv, DirEntryInfo, LINES_KEPT_FOR, LinesCache};
use term_ssh::SshConnection;
use tokio::task::JoinSet;

/// Most links in one directory that are looked behind to see whether they lead to a directory.
const MAX_LINKS_FOLLOWED: usize = 200;
/// How long the commands of a host are taken for the same.
const COMMANDS_KEPT_FOR: Duration = Duration::from_secs(120);
/// On a host that keeps a record of every command it is worth waiting longer to run one again.
const RECORDED_LINES_KEPT_FOR: Duration = Duration::from_secs(60);
const RECORDED_COMMANDS_KEPT_FOR: Duration = Duration::from_secs(3600);

/// Remote [`CompletionEnv`] backed by the active multiplexed SSH connection:
/// - `list_dir` queries the SFTP subsystem directly (zero PTY interference)
/// - `run_generator` uses ephemeral out-of-band SSH exec channels
/// - `list_path_executables` caches remote `$PATH` binaries once per session
pub struct SshCompletionEnv {
    conn: Arc<SshConnection>,
    ssh_hosts_fn: Arc<dyn Fn() -> Vec<(String, String)> + Send + Sync>,
    seen: Arc<Seen>,
    /// Makes do with what is there without running anything.
    is_quiet: bool,
    left_out: AtomicBool,
}

/// What the host has said so far.
#[derive(Default)]
struct Seen {
    dirs: Mutex<HashMap<String, (Instant, Vec<DirEntryInfo>)>>,
    lines: LinesCache,
    commands: Mutex<Option<(Instant, Vec<String>)>>,
}

impl SshCompletionEnv {
    pub fn new(
        conn: Arc<SshConnection>,
        ssh_hosts_fn: impl Fn() -> Vec<(String, String)> + Send + Sync + 'static,
    ) -> Self {
        Self {
            conn,
            ssh_hosts_fn: Arc::new(ssh_hosts_fn),
            seen: Arc::default(),
            is_quiet: false,
            left_out: AtomicBool::new(false),
        }
    }

    /// Every command for completion goes through here.
    async fn run(&self, command: &str, cwd: &str, patience: Duration) -> Result<Vec<String>> {
        if self.is_quiet {
            self.left_out.store(true, Ordering::Relaxed);
            bail!("nothing is run here without being asked for");
        }
        self.conn.exec_lines(command, cwd, patience).await
    }

    /// How old something may be, if it is good for `usual` elsewhere.
    fn good_for(&self, usual: Duration, recorded: Duration) -> Duration {
        match (self.is_quiet, self.conn.is_jumpserver()) {
            (true, _) => Duration::MAX,
            (false, true) => recorded,
            (false, false) => usual,
        }
    }
}

#[async_trait]
impl CompletionEnv for SshCompletionEnv {
    async fn list_dir(&self, dir: &str) -> Result<Vec<DirEntryInfo>> {
        let key = dir.to_string();
        {
            let guard = self.seen.dirs.lock();
            if let Some((ts, cached)) = guard.get(&key)
                && ts.elapsed() < Duration::from_secs(3)
            {
                return Ok(cached.clone());
            }
        }

        let entries: Vec<DirEntryInfo> = if let Some(sftp) = &self.conn.sftp {
            let listed = sftp.list_dir(dir).await?;
            // Links are asked about all at once, so they cost a single round trip together.
            let mut links = JoinSet::new();
            for (idx, e) in listed.iter().enumerate().filter(|(_, e)| e.is_symlink) {
                if links.len() == MAX_LINKS_FOLLOWED {
                    break;
                }
                let (conn, path) = (Arc::clone(&self.conn), e.full_path.clone());
                links.spawn(async move {
                    let sftp = conn.sftp.as_ref()?;
                    sftp.is_dir(&path).await.then_some(idx)
                });
            }
            let mut entries: Vec<DirEntryInfo> = listed
                .into_iter()
                .map(|e| DirEntryInfo {
                    name: e.name,
                    is_dir: e.is_dir,
                })
                .collect();
            while let Some(link) = links.join_next().await {
                if let Ok(Some(idx)) = link {
                    entries[idx].is_dir = true;
                }
            }
            entries
        } else {
            // Fallback when SFTP is disabled on the remote host. `-L` marks links to directories too.
            let escaped = dir.replace('\'', "'\"'\"'");
            let lines = self
                .run(
                    &format!("ls -1ApL '{escaped}' 2>/dev/null | head -n 1000"),
                    dir,
                    Duration::from_millis(900),
                )
                .await?;
            lines
                .into_iter()
                .map(|line| {
                    if let Some(d) = line.strip_suffix('/') {
                        DirEntryInfo {
                            name: d.to_string(),
                            is_dir: true,
                        }
                    } else {
                        DirEntryInfo {
                            name: line,
                            is_dir: false,
                        }
                    }
                })
                .collect()
        };

        self.seen
            .dirs
            .lock()
            .insert(key, (Instant::now(), entries.clone()));
        Ok(entries)
    }

    async fn run_generator(&self, shell_cmd: &str, cwd: &str) -> Result<Vec<String>> {
        let max_age = self.good_for(LINES_KEPT_FOR, RECORDED_LINES_KEPT_FOR);
        if let Some(lines) = self.seen.lines.get(shell_cmd, cwd, max_age) {
            return Ok(lines);
        }
        let lines = self.run(shell_cmd, cwd, Duration::from_millis(1200)).await;
        if !self.is_quiet {
            // What does not work is not tried again at every keystroke either.
            let known = lines.as_deref().unwrap_or_default();
            self.seen.lines.keep(shell_cmd, cwd, known);
        }
        lines
    }

    async fn list_path_executables(&self) -> Result<Vec<String>> {
        let max_age = self.good_for(COMMANDS_KEPT_FOR, RECORDED_COMMANDS_KEPT_FOR);
        if let Some((at, commands)) = self.seen.commands.lock().as_ref()
            && at.elapsed() < max_age
        {
            return Ok(commands.clone());
        }

        let cmd = r#"IFS=:; for d in $PATH; do [ -d "$d" ] && ls -1 "$d" 2>/dev/null; done | sort -u | head -n 6000"#;
        let home = &self.conn.remote_home;
        let commands = self.run(cmd, home, Duration::from_millis(1500)).await;
        if !self.is_quiet {
            let known = commands.as_deref().unwrap_or_default();
            *self.seen.commands.lock() = Some((Instant::now(), known.to_vec()));
        }
        commands
    }

    fn ssh_hosts(&self) -> Vec<(String, String)> {
        (self.ssh_hosts_fn)()
    }

    fn home_dir(&self) -> String {
        self.conn.remote_home.clone()
    }

    fn quiet(&self) -> Option<Arc<dyn CompletionEnv>> {
        let is_recorded = self.conn.is_jumpserver();
        is_recorded.then(|| {
            let quiet = Self {
                conn: Arc::clone(&self.conn),
                ssh_hosts_fn: Arc::clone(&self.ssh_hosts_fn),
                seen: Arc::clone(&self.seen),
                is_quiet: true,
                left_out: AtomicBool::new(false),
            };
            Arc::new(quiet) as Arc<dyn CompletionEnv>
        })
    }

    fn left_out(&self) -> bool {
        self.left_out.load(Ordering::Relaxed)
    }

    fn knows_commands(&self) -> bool {
        let commands = self.seen.commands.lock();
        commands
            .as_ref()
            .is_some_and(|(_, names)| !names.is_empty())
    }
}

/// Safe no-op POSIX [`CompletionEnv`] used whenever the terminal shell has moved onto another
/// host or container without an attached SFTP/Exec connection (e.g. while a direct `ssh ...`
/// sidecar is still connecting, when a second password is needed, behind a bastion menu, or inside
/// a nested `ssh` / `docker exec` subshell), preventing local Mac/Windows paths, `$HOME`, and
/// `$PATH` binaries from ever leaking into remote completions.
pub struct UnattachedRemoteCompletionEnv {
    ssh_hosts_fn: Arc<dyn Fn() -> Vec<(String, String)> + Send + Sync>,
}

impl UnattachedRemoteCompletionEnv {
    pub fn new(ssh_hosts_fn: Arc<dyn Fn() -> Vec<(String, String)> + Send + Sync>) -> Self {
        Self { ssh_hosts_fn }
    }
}

#[async_trait]
impl CompletionEnv for UnattachedRemoteCompletionEnv {
    async fn list_dir(&self, _dir: &str) -> Result<Vec<DirEntryInfo>> {
        bail!("remote filesystem is not attached")
    }

    async fn run_generator(&self, _shell_cmd: &str, _cwd: &str) -> Result<Vec<String>> {
        Ok(Vec::new())
    }

    async fn list_path_executables(&self) -> Result<Vec<String>> {
        Ok(Vec::new())
    }

    fn ssh_hosts(&self) -> Vec<(String, String)> {
        (self.ssh_hosts_fn)()
    }

    fn home_dir(&self) -> String {
        String::new()
    }

    fn knows_commands(&self) -> bool {
        false
    }
}
