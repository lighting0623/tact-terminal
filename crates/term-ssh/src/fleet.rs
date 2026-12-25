use std::collections::BTreeMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::{Semaphore, mpsc};

use crate::client::{SshConnectOptions, SshConnection};
use crate::profile::{HostProtocol, SshHostProfile, SshHostStore};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FleetHostStatus {
    Pending,
    Running,
    Success,
    Failed,
}

#[derive(Clone, Debug)]
pub struct FleetHostResult {
    pub host_id: String,
    pub host_name: String,
    pub address: String,
    pub group: String,
    pub is_production: bool,
    pub status: FleetHostStatus,
    pub exit_code: Option<i32>,
    pub duration_ms: u64,
    pub stdout: String,
    pub stderr: String,
    pub error: Option<String>,
    /// Normalized output fingerprint so identical outputs across a cluster group together cleanly.
    pub output_hash: u64,
}

impl FleetHostResult {
    pub fn pending(p: &SshHostProfile, is_production: bool) -> Self {
        Self {
            host_id: p.id.clone(),
            host_name: p.name.clone(),
            address: p.display_address(),
            group: p.group.clone(),
            is_production,
            status: FleetHostStatus::Pending,
            exit_code: None,
            duration_ms: 0,
            stdout: String::new(),
            stderr: String::new(),
            error: None,
            output_hash: 0,
        }
    }

    pub fn combined_preview(&self) -> String {
        if let Some(err) = &self.error {
            return err.clone();
        }
        let s = self.stdout.trim();
        let e = self.stderr.trim();
        match (s.is_empty(), e.is_empty()) {
            (false, true) => s.to_string(),
            (true, false) => e.to_string(),
            (false, false) => format!("{s}\n--- stderr ---\n{e}"),
            (true, true) => "(无输出)".into(),
        }
    }
}

/// Stable output fingerprint ignoring leading/trailing whitespace differences.
pub fn compute_output_fingerprint(exit_code: i32, stdout: &str, stderr: &str) -> u64 {
    let mut h = DefaultHasher::new();
    exit_code.hash(&mut h);
    stdout.trim().hash(&mut h);
    stderr.trim().hash(&mut h);
    h.finish()
}

/// Group finished fleet results by `(output_hash)` returning clusters sorted largest-first
/// (outliers with smaller counts stand out immediately).
pub fn group_fleet_outputs(results: &[FleetHostResult]) -> Vec<(u64, Vec<String>)> {
    let mut buckets: BTreeMap<u64, Vec<String>> = BTreeMap::new();
    for r in results {
        if matches!(r.status, FleetHostStatus::Success | FleetHostStatus::Failed) {
            buckets
                .entry(r.output_hash)
                .or_default()
                .push(r.host_name.clone());
        }
    }
    let mut groups: Vec<(u64, Vec<String>)> = buckets.into_iter().collect();
    groups.sort_by_key(|a| std::cmp::Reverse(a.1.len()));
    groups
}

/// How long a single host may take. Both limits together make sure that a run comes to an end: a host
/// that accepts the connection and then stays silent would otherwise hold it up forever.
#[derive(Clone, Copy, Debug)]
pub struct FleetLimits {
    pub connect: Duration,
    pub command: Duration,
}

impl Default for FleetLimits {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(20),
            command: Duration::from_secs(20),
        }
    }
}

/// Execute `command` concurrently across `hosts` (bounded by `concurrency`) using ephemeral
/// multiplexed SSH exec connections and stream each host's status transition to `tx`. By the time
/// this returns, every host has been reported as succeeded or failed.
pub async fn run_fleet_command(
    hosts: Vec<(SshHostProfile, bool)>,
    store_snapshot: SshHostStore,
    command: String,
    concurrency: usize,
    limits: FleetLimits,
    agent_socket: Option<String>,
    tx: mpsc::UnboundedSender<FleetHostResult>,
) {
    let sem = Arc::new(Semaphore::new(concurrency.clamp(1, 32)));
    let store = Arc::new(store_snapshot);
    let mut handles = Vec::with_capacity(hosts.len());

    for (profile, is_prod) in hosts {
        if profile.protocol != HostProtocol::Ssh {
            let mut skipped = FleetHostResult::pending(&profile, is_prod);
            skipped.status = FleetHostStatus::Failed;
            skipped.error = Some("跳过非 SSH 协议资产（RDP）".into());
            let _ = tx.send(skipped);
            continue;
        }
        let permit_sem = Arc::clone(&sem);
        let store_ref = Arc::clone(&store);
        let cmd = command.clone();
        let sock = agent_socket.clone();
        let tx_c = tx.clone();
        let mut interrupted = FleetHostResult::pending(&profile, is_prod);
        interrupted.status = FleetHostStatus::Failed;
        interrupted.error = Some("执行意外中断".into());

        let handle = tokio::spawn(async move {
            let Ok(_permit) = permit_sem.acquire_owned().await else {
                return;
            };
            let mut row = FleetHostResult::pending(&profile, is_prod);
            row.status = FleetHostStatus::Running;
            let _ = tx_c.send(row.clone());

            let started = Instant::now();
            let opts = SshConnectOptions {
                profile: profile.clone(),
                password: None,
                totp_secret: None,
                passphrase: None,
                cols: 120,
                rows: 32,
                trust_on_first_use: true,
                agent_socket: sock,
                forward_agent: profile.forward_agent,
                asker: None,
                start_in: None,
            };

            let connected = tokio::time::timeout(
                limits.connect,
                SshConnection::connect_sidecar(opts, &store_ref),
            )
            .await
            .unwrap_or_else(|_| {
                Err(anyhow::anyhow!(
                    "{} 秒内没有连上",
                    limits.connect.as_secs_f32()
                ))
            });
            match connected {
                Ok(conn) => {
                    let exec_res = conn.exec_capture(&cmd, "", limits.command).await;
                    conn.close();
                    row.duration_ms = started.elapsed().as_millis() as u64;
                    match exec_res {
                        Ok(out) => {
                            row.exit_code = Some(out.exit_code);
                            row.status = if out.exit_code == 0 {
                                FleetHostStatus::Success
                            } else {
                                FleetHostStatus::Failed
                            };
                            row.output_hash =
                                compute_output_fingerprint(out.exit_code, &out.stdout, &out.stderr);
                            row.stdout = out.stdout;
                            row.stderr = out.stderr;
                        }
                        Err(err) => {
                            row.status = FleetHostStatus::Failed;
                            row.error = Some(format!("命令执行失败：{err}"));
                            row.output_hash = compute_output_fingerprint(-1, "", &err.to_string());
                        }
                    }
                }
                Err(err) => {
                    row.duration_ms = started.elapsed().as_millis() as u64;
                    row.status = FleetHostStatus::Failed;
                    row.error = Some(format!("SSH 连接失败：{err}"));
                    row.output_hash = compute_output_fingerprint(-2, "", &err.to_string());
                }
            }
            let _ = tx_c.send(row);
        });
        handles.push((handle, interrupted));
    }

    for (handle, interrupted) in handles {
        if handle.await.is_err() {
            let _ = tx.send(interrupted);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run a command on SSH hosts at these local ports and collect what is reported last for each.
    async fn run_on(ports: &[u16], limits: FleetLimits) -> Vec<FleetHostResult> {
        let hosts = ports
            .iter()
            .map(|port| {
                let mut profile = SshHostProfile::new(port.to_string(), "127.0.0.1", "nobody");
                profile.id = port.to_string();
                profile.port = *port;
                (profile, false)
            })
            .collect();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let store = SshHostStore::load("/no/such/hosts.toml".into(), None);
        run_fleet_command(hosts, store, "true".into(), 8, limits, None, tx).await;
        let mut last: BTreeMap<String, FleetHostResult> = BTreeMap::new();
        while let Some(row) = rx.recv().await {
            last.insert(row.host_id.clone(), row);
        }
        last.into_values().collect()
    }

    #[tokio::test]
    async fn a_run_ends_even_when_a_host_never_answers() {
        // One accepts the connection and then says nothing, the other is not there at all.
        let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let silent_port = silent.local_addr().unwrap().port();
        let keep_open = tokio::spawn(async move {
            let mut open = Vec::new();
            while let Ok((stream, _)) = silent.accept().await {
                open.push(stream);
            }
        });
        let gone = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let gone_port = gone.local_addr().unwrap().port();
        drop(gone);

        let limits = FleetLimits {
            connect: Duration::from_millis(400),
            command: Duration::from_millis(400),
        };
        let started = Instant::now();
        let rows = run_on(&[silent_port, gone_port], limits).await;
        assert!(started.elapsed() < Duration::from_secs(3));
        assert_eq!(rows.len(), 2);
        for row in &rows {
            assert_eq!(row.status, FleetHostStatus::Failed, "{row:?}");
        }
        let silent_row = rows.iter().find(|r| r.host_id == silent_port.to_string());
        let reason = silent_row.and_then(|r| r.error.clone()).unwrap();
        assert!(reason.contains("0.4 秒内没有连上"), "{reason}");
        keep_open.abort();
    }

    #[test]
    fn groups_identical_cluster_outputs_and_isolates_outliers() {
        let h_ok = compute_output_fingerprint(0, "active (running)\n", "");
        let h_ok_ws = compute_output_fingerprint(0, "  active (running)  ", "");
        let h_bad = compute_output_fingerprint(3, "inactive (dead)\n", "");
        assert_eq!(h_ok, h_ok_ws);
        assert_ne!(h_ok, h_bad);

        let mk = |name: &str, hash: u64, ok: bool| FleetHostResult {
            host_id: name.into(),
            host_name: name.into(),
            address: "10.0.0.1".into(),
            group: "prod".into(),
            is_production: true,
            status: if ok {
                FleetHostStatus::Success
            } else {
                FleetHostStatus::Failed
            },
            exit_code: Some(if ok { 0 } else { 3 }),
            duration_ms: 120,
            stdout: String::new(),
            stderr: String::new(),
            error: None,
            output_hash: hash,
        };
        let rows = vec![
            mk("web-1", h_ok, true),
            mk("web-2", h_ok, true),
            mk("web-3", h_bad, false),
        ];
        let clusters = group_fleet_outputs(&rows);
        assert_eq!(clusters.len(), 2);
        assert_eq!(clusters[0].1.len(), 2);
        assert_eq!(clusters[1].1, vec!["web-3".to_string()]);
    }
}
