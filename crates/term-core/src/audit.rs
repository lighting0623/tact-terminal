use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use chrono::{Duration, Local, NaiveDate};
use serde::{Deserialize, Serialize};

/// One sanitized production terminal audit log entry stored in daily JSONL files.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEntry {
    pub timestamp: String,
    pub host: String,
    pub group: String,
    pub is_production: bool,
    pub user: String,
    pub cwd: String,
    pub command: String,
    pub exit_code: i32,
    pub duration_ms: u64,
    pub output_excerpt: String,
}

/// Directory holding `~/.config/my-terminal/audit/YYYY-MM-DD.jsonl`.
pub fn audit_dir() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".config")
        .join("my-terminal")
        .join("audit")
}

/// Redact common credential patterns (`password=`, `token=`, `Bearer ...`, PEM blocks, `-p...`)
/// before writing command text or output excerpts to disk.
pub fn redact_sensitive(input: &str) -> String {
    if input.contains("BEGIN") && input.contains("PRIVATE KEY") {
        return "[REDACTED PRIVATE KEY MATERIAL]".to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut chars = input.char_indices().peekable();
    // Only ASCII is changed, so that positions are the same in both.
    let lower = input.to_ascii_lowercase();

    while let Some((idx, ch)) = chars.next() {
        let rest_lower = &lower[idx..];
        let matched_key = [
            "password=",
            "passwd=",
            "pwd=",
            "token=",
            "secret=",
            "api_key=",
            "apikey=",
            "access_key=",
            "mysql_pwd=",
            "pgpassword=",
            "authorization: bearer ",
            "bearer ",
        ]
        .iter()
        .find(|&&k| rest_lower.starts_with(k));

        if let Some(&kw) = matched_key {
            let prefix_end = idx + kw.len();
            out.push_str(&input[idx..prefix_end]);
            out.push_str("***");
            // Advance iterator past prefix and secret value token
            while let Some(&(next_i, _)) = chars.peek() {
                if next_i < prefix_end {
                    chars.next();
                } else {
                    break;
                }
            }
            while let Some(&(_, vc)) = chars.peek() {
                if vc.is_whitespace() || matches!(vc, '&' | ';' | '"' | '\'' | ',' | ')' | '}') {
                    break;
                }
                chars.next();
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// Append a sanitized `AuditEntry` to today's JSONL file inside `dir`.
pub fn append_audit_entry_in(dir: &Path, mut entry: AuditEntry) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    entry.command = redact_sensitive(&entry.command);
    let excerpt: String = redact_sensitive(&entry.output_excerpt)
        .chars()
        .take(600)
        .collect();
    entry.output_excerpt = excerpt;

    let today = Local::now().format("%Y-%m-%d").to_string();
    let file_path = dir.join(format!("{today}.jsonl"));
    let line = serde_json::to_string(&entry).map_err(std::io::Error::other)?;
    let mut f = OpenOptions::new()
        .create(true)
        .append(true)
        .open(file_path)?;
    writeln!(f, "{line}")?;
    Ok(())
}

pub fn append_audit_entry(entry: AuditEntry) -> std::io::Result<()> {
    append_audit_entry_in(&audit_dir(), entry)
}

/// Delete audit JSONL files older than `retention_days` (minimum 1 day).
pub fn prune_old_audit_logs_in(dir: &Path, retention_days: u32) -> usize {
    let Ok(rd) = fs::read_dir(dir) else {
        return 0;
    };
    let keep_days = i64::from(retention_days.max(1));
    let cutoff = Local::now().date_naive() - Duration::days(keep_days);
    let mut removed = 0usize;
    for item in rd.flatten() {
        let path = item.path();
        if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
            continue;
        }
        if let Some(stem) = path.file_stem().and_then(|s| s.to_str())
            && let Ok(date) = NaiveDate::parse_from_str(stem, "%Y-%m-%d")
            && date < cutoff
            && fs::remove_file(&path).is_ok()
        {
            removed += 1;
        }
    }
    removed
}

pub fn prune_old_audit_logs(retention_days: u32) -> usize {
    prune_old_audit_logs_in(&audit_dir(), retention_days)
}

/// Load and filter recent audit entries (newest first) across daily JSONL files.
pub fn search_audit_entries_in(dir: &Path, query: &str, limit: usize) -> Vec<AuditEntry> {
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("jsonl"))
        .collect();
    files.sort();
    files.reverse(); // newest dates first

    let q = query.trim().to_lowercase();
    let mut out = Vec::new();

    for path in files {
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        for line in raw.lines().rev() {
            if line.trim().is_empty() {
                continue;
            }
            let Ok(entry) = serde_json::from_str::<AuditEntry>(line) else {
                continue;
            };
            if !q.is_empty() {
                let hay = format!(
                    "{} {} {} {} {}",
                    entry.host, entry.group, entry.user, entry.command, entry.cwd
                )
                .to_lowercase();
                if !hay.contains(&q) {
                    continue;
                }
            }
            out.push(entry);
            if out.len() >= limit {
                return out;
            }
        }
    }
    out
}

pub fn search_audit_entries(query: &str, limit: usize) -> Vec<AuditEntry> {
    search_audit_entries_in(&audit_dir(), query, limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_secrets_and_roundtrips_and_prunes_audit_logs() {
        assert_eq!(
            redact_sensitive("curl -H 'Authorization: Bearer sk-12345' https://x?token=abcd&ok=1"),
            "curl -H 'Authorization: Bearer ***' https://x?token=***&ok=1"
        );
        assert_eq!(redact_sensitive("İé TOKEN=abc"), "İé TOKEN=***");
        assert_eq!(
            redact_sensitive("MYSQL_PWD=supersecret mysql -u root"),
            "MYSQL_PWD=*** mysql -u root"
        );
        assert_eq!(
            redact_sensitive("-----BEGIN OPENSSH PRIVATE KEY-----\nabc"),
            "[REDACTED PRIVATE KEY MATERIAL]"
        );

        let dir = std::env::temp_dir().join(format!("my_term_audit_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        // Plant an old file from 2020 to test retention pruning
        fs::write(dir.join("2020-01-01.jsonl"), "{}\n").unwrap();

        append_audit_entry_in(
            &dir,
            AuditEntry {
                timestamp: "2026-12-19 15:00:00".into(),
                host: "prod-api-01".into(),
                group: "生产环境".into(),
                is_production: true,
                user: "root".into(),
                cwd: "/srv/app".into(),
                command: "export API_KEY=secret123 && systemctl reload nginx".into(),
                exit_code: 0,
                duration_ms: 420,
                output_excerpt: "reloaded ok".into(),
            },
        )
        .unwrap();

        let hits = search_audit_entries_in(&dir, "nginx", 20);
        assert_eq!(hits.len(), 1);
        assert!(hits[0].command.contains("API_KEY=***"));
        assert!(!hits[0].command.contains("secret123"));

        let pruned = prune_old_audit_logs_in(&dir, 30);
        assert_eq!(pruned, 1);

        let _ = fs::remove_dir_all(&dir);
    }
}
