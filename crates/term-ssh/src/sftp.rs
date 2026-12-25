mod journal;
mod transfers;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64};

pub use journal::UnfinishedUpload;
use transfers::Recorded;
pub use transfers::{TransferSummary, UploadPlan};

use anyhow::{Result, bail};
use chrono::{DateTime, Local};
use parking_lot::RwLock;
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::{FileAttributes, FileType};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::watch;
use uuid::Uuid;

const CUT_OFF: &str = "连接断了";

/// An error in words. Those that the library has for a lost connection mean nothing to the user.
pub fn describe(error: &anyhow::Error) -> String {
    let cause = error.root_cause().to_string();
    let is_lost = ["session closed", "sender dropped", "SendError", "RecvError"]
        .iter()
        .any(|text| cause.starts_with(text));
    match cause.as_str() {
        _ if is_lost => CUT_OFF.into(),
        "Timeout" => "服务器没有回应".into(),
        _ => error.to_string(),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteEntry {
    pub name: String,
    pub full_path: String,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub size: u64,
    pub permissions: String,
    /// Raw POSIX permission bits masked to `0o7777` (e.g. `0o644`, `0o755`).
    pub raw_mode: u32,
    pub modified_ts: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransferDirection {
    Upload,
    Download,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransferStatus {
    Pending,
    InProgress,
    Completed,
    Failed(String),
    Cancelled,
}

impl TransferStatus {
    pub fn is_finished(&self) -> bool {
        matches!(
            self,
            TransferStatus::Completed | TransferStatus::Failed(_) | TransferStatus::Cancelled
        )
    }
}

#[derive(Clone, Debug)]
pub struct TransferTask {
    pub id: Uuid,
    pub direction: TransferDirection,
    pub file_name: String,
    pub local_path: PathBuf,
    pub remote_path: String,
    pub bytes_done: u64,
    pub total_bytes: u64,
    /// Smoothed real-time transfer throughput in bytes/sec.
    pub speed_bps: f64,
    pub status: TransferStatus,
    pub started_at: DateTime<Local>,
    /// What is at the destination was put there by this transfer. Only then may a retry go on
    /// where it ends.
    pub owns_target: bool,
    /// The user agreed to replace what is at the destination.
    pub replaces: bool,
    /// Where it stands in the record of an upload.
    recorded: Option<Recorded>,
}

impl TransferTask {
    pub fn progress_ratio(&self) -> f32 {
        if self.total_bytes == 0 {
            if matches!(self.status, TransferStatus::Completed) {
                1.0
            } else {
                0.0
            }
        } else {
            (self.bytes_done as f32 / self.total_bytes as f32).clamp(0.0, 1.0)
        }
    }

    pub fn eta_secs(&self) -> Option<u64> {
        if !matches!(self.status, TransferStatus::InProgress)
            || self.speed_bps < 1.0
            || self.total_bytes <= self.bytes_done
        {
            return None;
        }
        let rem = (self.total_bytes - self.bytes_done) as f64;
        Some((rem / self.speed_bps).ceil() as u64)
    }

    pub fn format_speed(&self) -> String {
        if self.speed_bps < 1.0 {
            String::new()
        } else {
            format!("{}/s", format_human_size(self.speed_bps as u64))
        }
    }

    pub fn format_eta(&self) -> String {
        let Some(secs) = self.eta_secs() else {
            return String::new();
        };
        if secs < 60 {
            format!("剩余 {secs}s")
        } else if secs < 3600 {
            format!("剩余 {}m{}s", secs / 60, secs % 60)
        } else {
            format!("剩余 {}h{}m", secs / 3600, (secs % 3600) / 60)
        }
    }
}

/// High-level multiplexed SFTP client with live upload/download transfer queue
/// supporting single files and recursive directory drag-and-drop uploads.
pub struct SftpClient {
    session: Arc<SftpSession>,
    transfers: Arc<RwLock<Vec<TransferTask>>>,
    cancel_flags: Arc<RwLock<HashMap<Uuid, Arc<AtomicBool>>>>,
    /// How often everything was cancelled. It tells a transfer of many files to stop.
    stops: AtomicU64,
    /// Another connection has taken the place of this one.
    is_over: watch::Sender<bool>,
}

impl SftpClient {
    pub fn new(session: SftpSession) -> Self {
        Self {
            session: Arc::new(session),
            transfers: Arc::new(RwLock::new(Vec::new())),
            cancel_flags: Arc::new(RwLock::new(HashMap::new())),
            stops: AtomicU64::new(0),
            is_over: watch::Sender::new(false),
        }
    }

    pub async fn canonicalize(&self, path: &str) -> Result<String> {
        let p = self.session.canonicalize(path.to_string()).await?;
        Ok(p)
    }

    pub async fn list_dir(&self, path: &str) -> Result<Vec<RemoteEntry>> {
        let normalized = if path.is_empty() { "." } else { path };
        let rd = self.session.read_dir(normalized.to_string()).await?;
        let mut entries = Vec::new();
        for item in rd {
            let name = item.file_name();
            let full_path = join_remote_path(normalized, &name);
            let meta = item.metadata();
            let ft = item.file_type();
            let is_dir = ft == FileType::Dir;
            let is_symlink = ft == FileType::Symlink;
            let size = meta.size.unwrap_or(0);
            let raw_mode = meta.permissions.unwrap_or(0) & 0o7777;
            let permissions = format_permissions(meta.permissions.unwrap_or(0), is_dir, is_symlink);
            let modified_ts = meta.mtime;
            entries.push(RemoteEntry {
                name,
                full_path,
                is_dir,
                is_symlink,
                size,
                permissions,
                raw_mode,
                modified_ts,
            });
        }
        entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then(a.name.cmp(&b.name)));
        Ok(entries)
    }

    /// Whether `path` is a directory once links are followed.
    pub async fn is_dir(&self, path: &str) -> bool {
        self.session
            .metadata(path.to_string())
            .await
            .is_ok_and(|meta| meta.is_dir())
    }

    pub async fn create_dir(&self, path: &str) -> Result<()> {
        self.session.create_dir(path.to_string()).await?;
        Ok(())
    }

    pub async fn rename(&self, old_path: &str, new_path: &str) -> Result<()> {
        self.session
            .rename(old_path.to_string(), new_path.to_string())
            .await?;
        Ok(())
    }

    pub async fn remove_file(&self, path: &str) -> Result<()> {
        self.session.remove_file(path.to_string()).await?;
        Ok(())
    }

    pub async fn remove_dir(&self, path: &str) -> Result<()> {
        self.session.remove_dir(path.to_string()).await?;
        Ok(())
    }

    /// Update POSIX file/directory permission bits (e.g. `0o644`, `0o755`) over SFTP `SETSTAT`.
    pub async fn chmod(&self, path: &str, mode: u32) -> Result<()> {
        let mut attrs = FileAttributes::empty();
        attrs.permissions = Some(mode & 0o7777);
        self.session.set_metadata(path.to_string(), attrs).await?;
        Ok(())
    }

    /// Read a remote UTF-8 text file for the built-in online editor, rejecting oversized (> `max_bytes`)
    /// or binary files with a user-friendly Chinese error message.
    pub async fn read_text_file_checked(
        &self,
        remote_path: &str,
        max_bytes: usize,
    ) -> Result<String> {
        if let Ok(meta) = self.session.metadata(remote_path.to_string()).await
            && let Some(size) = meta.size
            && size as usize > max_bytes
        {
            bail!(
                "文件体积过大（{}），在线编辑器上限为 {}",
                format_human_size(size),
                format_human_size(max_bytes as u64)
            );
        }
        let mut file = self.session.open(remote_path.to_string()).await?;
        let mut out = Vec::new();
        let mut chunk = vec![0u8; 32 * 1024];
        while out.len() <= max_bytes {
            let to_read = chunk.len().min((max_bytes + 1) - out.len());
            let n = file.read(&mut chunk[..to_read]).await?;
            if n == 0 {
                break;
            }
            out.extend_from_slice(&chunk[..n]);
        }
        let _ = file.close().await;
        if out.len() > max_bytes {
            bail!(
                "文件体积超过在线编辑上限 {}",
                format_human_size(max_bytes as u64)
            );
        }
        if !is_likely_text_bytes(&out) {
            bail!("检测到二进制文件，请直接下载到本地查看");
        }
        Ok(String::from_utf8_lossy(&out).to_string())
    }

    /// Read a remote UTF-8 text file up to `max_bytes` (used by MCP `sftp_read_file`).
    pub async fn read_text_file(&self, remote_path: &str, max_bytes: usize) -> Result<String> {
        let mut file = self.session.open(remote_path.to_string()).await?;
        let mut out = Vec::new();
        let mut chunk = vec![0u8; 32 * 1024];
        while out.len() < max_bytes {
            let to_read = chunk.len().min(max_bytes - out.len());
            let n = file.read(&mut chunk[..to_read]).await?;
            if n == 0 {
                break;
            }
            out.extend_from_slice(&chunk[..n]);
        }
        let _ = file.close().await;
        Ok(String::from_utf8_lossy(&out).to_string())
    }

    /// Write UTF-8 text content to a remote file (used by MCP `sftp_write_file`).
    pub async fn write_text_file(&self, remote_path: &str, content: &str) -> Result<usize> {
        if let Some(parent) = remote_parent_dir(remote_path) {
            self.ensure_remote_dir(&parent, &mut HashSet::new()).await;
        }
        let mut file = self.session.create(remote_path.to_string()).await?;
        let bytes = content.as_bytes();
        file.write_all(bytes).await?;
        file.flush().await?;
        file.close().await?;
        Ok(bytes.len())
    }

    pub fn transfers_snapshot(&self) -> Vec<TransferTask> {
        self.transfers.read().clone()
    }

    pub fn clear_finished_transfers(&self) {
        self.transfers.write().retain(|t| {
            let is_cleared = t.status.is_finished();
            if let Some(recorded) = t.recorded.as_ref().filter(|_| is_cleared) {
                recorded.settle();
            }
            !is_cleared
        });
    }
}

pub fn join_remote_path(dir: &str, name: &str) -> String {
    if dir == "/" {
        format!("/{name}")
    } else if dir.is_empty() || dir == "." {
        name.to_string()
    } else {
        format!("{}/{}", dir.trim_end_matches('/'), name)
    }
}

pub fn remote_parent_dir(path: &str) -> Option<String> {
    let trimmed = path.trim_end_matches('/');
    let idx = trimmed.rfind('/')?;
    if idx == 0 {
        Some("/".to_string())
    } else {
        Some(trimmed[..idx].to_string())
    }
}

pub fn format_permissions(mode: u32, is_dir: bool, is_symlink: bool) -> String {
    let kind = if is_symlink {
        'l'
    } else if is_dir {
        'd'
    } else {
        '-'
    };
    let bits = [
        (0o400, 'r'),
        (0o200, 'w'),
        (0o100, 'x'),
        (0o040, 'r'),
        (0o020, 'w'),
        (0o010, 'x'),
        (0o004, 'r'),
        (0o002, 'w'),
        (0o001, 'x'),
    ];
    let mut s = String::with_capacity(10);
    s.push(kind);
    for (mask, ch) in bits {
        s.push(if mode & mask != 0 { ch } else { '-' });
    }
    s
}

pub fn format_human_size(bytes: u64) -> String {
    const UNITS: &[&str] = &["B", "KB", "MB", "GB", "TB"];
    let mut val = bytes as f64;
    let mut unit = 0;
    while val >= 1024.0 && unit + 1 < UNITS.len() {
        val /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{val:.1} {}", UNITS[unit])
    }
}

/// Format POSIX permission bits as 4-digit octal string (e.g. `0644`, `0755`).
pub fn format_octal_mode(mode: u32) -> String {
    format!("{:04o}", mode & 0o7777)
}

/// Parse an octal permission string like `"644"`, `"0755"`, or `"4755"`.
pub fn parse_octal_mode(raw: &str) -> Option<u32> {
    let trimmed = raw.trim().trim_start_matches("0o").trim_start_matches("0O");
    if trimmed.is_empty()
        || trimmed.len() > 4
        || !trimmed.bytes().all(|b| (b'0'..=b'7').contains(&b))
    {
        return None;
    }
    u32::from_str_radix(trimmed, 8).ok().map(|m| m & 0o7777)
}

/// Heuristic text vs binary detector (rejects NUL bytes and excessive non-text control characters).
pub fn is_likely_text_bytes(bytes: &[u8]) -> bool {
    let sample = &bytes[..bytes.len().min(8192)];
    if sample.is_empty() {
        return true;
    }
    if sample.contains(&0) {
        return false;
    }
    let ctrl_count = sample
        .iter()
        .filter(|&&b| b < 0x09 || (b > 0x0d && b < 0x20 && b != 0x1b))
        .count();
    (ctrl_count as f32 / sample.len() as f32) < 0.08
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_formats_octal_modes_and_detects_binary() {
        assert_eq!(parse_octal_mode("755"), Some(0o755));
        assert_eq!(parse_octal_mode("0644"), Some(0o644));
        assert_eq!(parse_octal_mode("4755"), Some(0o4755));
        assert_eq!(parse_octal_mode("0888"), None);
        assert_eq!(parse_octal_mode(""), None);
        assert_eq!(format_octal_mode(0o100644), "0644");
        assert_eq!(format_octal_mode(0o755), "0755");
        assert!(is_likely_text_bytes(
            "server {\n  listen 80; # 中文配置\n}\n".as_bytes()
        ));
        assert!(!is_likely_text_bytes(&[0x7f, b'E', b'L', b'F', 0x00, 0x02]));
    }
}
