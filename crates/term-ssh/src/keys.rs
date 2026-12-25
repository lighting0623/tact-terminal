use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use russh::keys::ssh_key::{HashAlg, LineEnding, PrivateKey, PublicKey};

use crate::agent::short_algorithm_label;
use crate::client::{SshConnectOptions, SshConnection};
use crate::profile::{SshHostStore, expand_tilde_path};
use crate::vault::{delete_key_passphrase, load_key_passphrase, store_key_passphrase};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SshKeyAlgorithm {
    #[default]
    Ed25519,
    Rsa4096,
    EcdsaP256,
}

impl SshKeyAlgorithm {
    pub const ALL: [SshKeyAlgorithm; 3] = [
        SshKeyAlgorithm::Ed25519,
        SshKeyAlgorithm::Rsa4096,
        SshKeyAlgorithm::EcdsaP256,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SshKeyAlgorithm::Ed25519 => "Ed25519",
            SshKeyAlgorithm::Rsa4096 => "RSA 4096",
            SshKeyAlgorithm::EcdsaP256 => "ECDSA P-256",
        }
    }

    pub fn default_filename(self) -> &'static str {
        match self {
            SshKeyAlgorithm::Ed25519 => "id_ed25519",
            SshKeyAlgorithm::Rsa4096 => "id_rsa",
            SshKeyAlgorithm::EcdsaP256 => "id_ecdsa",
        }
    }
}

/// Metadata for a local SSH keypair managed inside `~/.ssh` or referenced by a host profile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManagedSshKey {
    pub name: String,
    pub private_path: PathBuf,
    pub public_path: PathBuf,
    pub algorithm: String,
    pub fingerprint: String,
    pub comment: String,
    pub public_key_openssh: String,
    pub encrypted: bool,
    pub has_saved_passphrase: bool,
    pub loaded_in_agent: bool,
}

impl ManagedSshKey {
    pub fn display_path(&self) -> String {
        if let Some(home) = dirs::home_dir()
            && let Ok(rel) = self.private_path.strip_prefix(&home)
        {
            return format!("~/{}", rel.display());
        }
        self.private_path.display().to_string()
    }
}

pub fn ssh_keys_dir() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".ssh")
}

/// Scan `~/.ssh` and any extra host-referenced identity file paths for SSH keypairs.
pub fn scan_ssh_keys(
    extra_paths: &[String],
    agent_fingerprints: &HashSet<String>,
) -> Vec<ManagedSshKey> {
    scan_ssh_keys_in_dir(&ssh_keys_dir(), extra_paths, agent_fingerprints)
}

pub fn scan_ssh_keys_in_dir(
    dir: &Path,
    extra_paths: &[String],
    agent_fingerprints: &HashSet<String>,
) -> Vec<ManagedSshKey> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    let mut seen_canon: HashSet<PathBuf> = HashSet::new();

    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(fname) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if should_skip_ssh_filename(fname) {
                continue;
            }
            let canon = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            if seen_canon.insert(canon) {
                candidates.push(path);
            }
        }
    }

    for raw in extra_paths {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let path = expand_tilde_path(trimmed);
        if path.is_file() {
            let canon = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            if seen_canon.insert(canon) {
                candidates.push(path);
            }
        }
    }

    let mut keys: Vec<ManagedSshKey> = candidates
        .into_iter()
        .filter_map(|p| inspect_private_key_file(&p, agent_fingerprints))
        .collect();

    keys.sort_by(|a, b| {
        b.loaded_in_agent
            .cmp(&a.loaded_in_agent)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    keys
}

fn should_skip_ssh_filename(name: &str) -> bool {
    name.starts_with('.')
        || name.ends_with(".pub")
        || name.ends_with(".bak")
        || name.ends_with(".old")
        || matches!(
            name,
            "config"
                | "known_hosts"
                | "known_hosts.old"
                | "authorized_keys"
                | "authorized_keys2"
                | "environment"
                | "rc"
                | "allowed_signers"
        )
}

/// Inspect a single private key file without failing on encrypted keys.
pub fn inspect_private_key_file(
    private_path: &Path,
    agent_fingerprints: &HashSet<String>,
) -> Option<ManagedSshKey> {
    let raw = std::fs::read_to_string(private_path).ok()?;
    let trimmed = raw.trim();
    if !trimmed.contains("PRIVATE KEY-----") {
        return None;
    }

    let public_path = PathBuf::from(format!("{}.pub", private_path.display()));
    let name = private_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("key")
        .to_string();

    // Parse OpenSSH private key header (works even when passphrase-encrypted!)
    let (algorithm, fingerprint, comment, public_key_openssh, encrypted) = if let Ok(priv_key) =
        PrivateKey::from_openssh(trimmed)
    {
        let pubkey = priv_key.public_key();
        let comment = priv_key.comment().to_string();
        let alg = short_algorithm_label(pubkey.algorithm().as_str());
        let fp = pubkey.fingerprint(HashAlg::Sha256).to_string();
        let pub_str = pubkey
            .to_openssh()
            .ok()
            .map(|s| {
                if comment.is_empty() || s.split_whitespace().count() >= 3 {
                    s
                } else {
                    format!("{s} {comment}")
                }
            })
            .unwrap_or_default();
        (alg, fp, comment, pub_str, priv_key.is_encrypted())
    } else if let Ok(pub_raw) = std::fs::read_to_string(&public_path)
        && let Ok(pubkey) = PublicKey::from_openssh(pub_raw.trim())
    {
        // Fallback for legacy PEM (PKCS#1 / SEC1) keys paired with `.pub`
        let comment = pubkey.comment().to_string();
        let alg = short_algorithm_label(pubkey.algorithm().as_str());
        let fp = pubkey.fingerprint(HashAlg::Sha256).to_string();
        let encrypted = trimmed.contains("ENCRYPTED") || trimmed.contains("Proc-Type: 4,ENCRYPTED");
        (alg, fp, comment, pub_raw.trim().to_string(), encrypted)
    } else {
        let encrypted = trimmed.contains("ENCRYPTED") || trimmed.contains("Proc-Type: 4,ENCRYPTED");
        let alg = if trimmed.contains("RSA PRIVATE KEY") {
            "RSA".to_string()
        } else if trimmed.contains("EC PRIVATE KEY") {
            "ECDSA".to_string()
        } else {
            "PEM".to_string()
        };
        (alg, String::new(), String::new(), String::new(), encrypted)
    };

    let has_saved_passphrase = load_key_passphrase(private_path).is_some();
    let loaded_in_agent = !fingerprint.is_empty() && agent_fingerprints.contains(&fingerprint);

    Some(ManagedSshKey {
        name,
        private_path: private_path.to_path_buf(),
        public_path,
        algorithm,
        fingerprint,
        comment,
        public_key_openssh,
        encrypted,
        has_saved_passphrase,
        loaded_in_agent,
    })
}

fn sanitize_key_name(name: &str) -> Result<String> {
    let cleaned = name.trim();
    if cleaned.is_empty() {
        bail!("请输入密钥名称");
    }
    if cleaned.contains('/') || cleaned.contains('\\') || cleaned.contains("..") {
        bail!("密钥名称不能包含路径分隔符");
    }
    Ok(cleaned.to_string())
}

fn ensure_private_permissions(dir: &Path, private_path: &Path, public_path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        let _ = std::fs::set_permissions(private_path, std::fs::Permissions::from_mode(0o600));
        if public_path.exists() {
            let _ = std::fs::set_permissions(public_path, std::fs::Permissions::from_mode(0o644));
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (dir, private_path, public_path);
    }
}

/// Generate a new SSH keypair inside `dir` (typically `~/.ssh`) using OpenSSH `ssh-keygen`.
pub fn generate_ssh_key(
    dir: &Path,
    name: &str,
    algorithm: SshKeyAlgorithm,
    comment: &str,
    passphrase: Option<&str>,
    save_passphrase_to_vault: bool,
) -> Result<ManagedSshKey> {
    let safe_name = sanitize_key_name(name)?;
    std::fs::create_dir_all(dir)
        .with_context(|| format!("创建 SSH 目录失败：{}", dir.display()))?;

    let private_path = dir.join(&safe_name);
    let public_path = PathBuf::from(format!("{}.pub", private_path.display()));
    if private_path.exists() {
        bail!("密钥文件已存在：{}", private_path.display());
    }

    let pass = passphrase.unwrap_or("");
    let mut cmd = Command::new("ssh-keygen");
    // No black window for it.
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000);
    cmd.arg("-q");
    match algorithm {
        SshKeyAlgorithm::Ed25519 => {
            cmd.args(["-t", "ed25519"]);
        }
        SshKeyAlgorithm::Rsa4096 => {
            cmd.args(["-t", "rsa", "-b", "4096"]);
        }
        SshKeyAlgorithm::EcdsaP256 => {
            cmd.args(["-t", "ecdsa", "-b", "256"]);
        }
    }
    cmd.arg("-N").arg(pass);
    cmd.arg("-C").arg(comment.trim());
    cmd.arg("-f").arg(&private_path);

    let out = cmd
        .output()
        .context("调用 ssh-keygen 失败，请确认系统已安装 OpenSSH")?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        bail!("生成 SSH 密钥失败：{}", stderr.trim());
    }

    ensure_private_permissions(dir, &private_path, &public_path);

    if save_passphrase_to_vault && !pass.is_empty() {
        let _ = store_key_passphrase(&private_path, pass);
    }

    inspect_private_key_file(&private_path, &HashSet::new())
        .ok_or_else(|| anyhow!("密钥已生成但解析元数据失败"))
}

/// Import an existing private key file into `dest_dir` with `0600` permissions and auto-generated `.pub`.
pub fn import_ssh_key_from_file(
    src_path: &Path,
    dest_dir: &Path,
    target_name: Option<&str>,
    passphrase: Option<&str>,
    save_passphrase_to_vault: bool,
) -> Result<ManagedSshKey> {
    let raw = std::fs::read_to_string(src_path)
        .with_context(|| format!("读取私钥文件失败：{}", src_path.display()))?;
    let inferred = src_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("imported_key");
    let final_name = target_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(inferred);
    import_ssh_key_from_pem(
        dest_dir,
        final_name,
        &raw,
        passphrase,
        save_passphrase_to_vault,
    )
}

/// Import a private key from pasted OpenSSH/PEM text into `dest_dir`, validating format & deriving `.pub`.
pub fn import_ssh_key_from_pem(
    dest_dir: &Path,
    name: &str,
    pem_text: &str,
    passphrase: Option<&str>,
    save_passphrase_to_vault: bool,
) -> Result<ManagedSshKey> {
    let safe_name = sanitize_key_name(name)?;
    let trimmed = pem_text.trim();
    if !trimmed.contains("PRIVATE KEY-----") {
        bail!("内容不是有效的 SSH 私钥（缺少 PRIVATE KEY 头部）");
    }

    let pass = passphrase.map(str::trim).filter(|s| !s.is_empty());
    // Validate and extract public key (supports OpenSSH and legacy PEM via russh::keys::decode_secret_key)
    let pub_openssh = if let Ok(pk) = PrivateKey::from_openssh(trimmed) {
        if pk.is_encrypted()
            && let Some(pp) = pass
        {
            pk.decrypt(pp).map_err(|_| anyhow!("私钥口令不正确"))?;
        }
        let comment = pk.comment().to_string();
        let base = pk.public_key().to_openssh().context("导出公钥失败")?;
        if comment.is_empty() || base.split_whitespace().count() >= 3 {
            base
        } else {
            format!("{base} {comment}")
        }
    } else {
        let decoded = russh::keys::decode_secret_key(trimmed, pass)
            .map_err(|e| anyhow!("无法解析私钥（若已加密请填写正确口令）：{e}"))?;
        decoded.public_key().to_openssh().context("导出公钥失败")?
    };

    std::fs::create_dir_all(dest_dir)
        .with_context(|| format!("创建 SSH 目录失败：{}", dest_dir.display()))?;
    let private_path = dest_dir.join(&safe_name);
    let public_path = PathBuf::from(format!("{}.pub", private_path.display()));
    if private_path.exists() {
        bail!("目标密钥已存在：{}，请换一个名称", safe_name);
    }

    let normalized_priv = if trimmed.ends_with('\n') {
        trimmed.to_string()
    } else {
        format!("{trimmed}\n")
    };
    std::fs::write(&private_path, normalized_priv)?;
    std::fs::write(&public_path, format!("{}\n", pub_openssh.trim()))?;
    ensure_private_permissions(dest_dir, &private_path, &public_path);

    if save_passphrase_to_vault && let Some(pp) = pass {
        let _ = store_key_passphrase(&private_path, pp);
    }

    let _ = LineEnding::LF;
    inspect_private_key_file(&private_path, &HashSet::new())
        .ok_or_else(|| anyhow!("密钥导入完成但解析失败"))
}

/// Delete a key's stored vault passphrase and optionally delete its private + `.pub` files on disk.
pub fn delete_ssh_key(private_path: &Path, delete_files: bool) -> Result<()> {
    let _ = delete_key_passphrase(private_path);
    if delete_files {
        if private_path.exists() {
            std::fs::remove_file(private_path)
                .with_context(|| format!("删除私钥失败：{}", private_path.display()))?;
        }
        let pub_path = PathBuf::from(format!("{}.pub", private_path.display()));
        if pub_path.exists() {
            let _ = std::fs::remove_file(&pub_path);
        }
    }
    Ok(())
}

/// Deploy an OpenSSH public key line onto a remote SSH host's `~/.ssh/authorized_keys`
/// (equivalent to `ssh-copy-id`, safe & idempotent).
pub async fn deploy_public_key_to_host(
    opts: SshConnectOptions,
    store: &SshHostStore,
    public_key_openssh: &str,
) -> Result<()> {
    let pub_line = public_key_openssh.trim();
    if pub_line.is_empty()
        || !pub_line.starts_with("ssh-")
            && !pub_line.starts_with("ecdsa-")
            && !pub_line.starts_with("sk-")
    {
        bail!("无效的 OpenSSH 公钥内容");
    }
    // Validate parse cleanly before sending to remote shell
    let _ = PublicKey::from_openssh(pub_line).context("公钥格式校验失败")?;

    let conn = SshConnection::connect_sidecar(opts, store).await?;
    let escaped = pub_line.replace('\'', "'\"'\"'");
    let cmd = format!(
        "mkdir -p ~/.ssh && chmod 700 ~/.ssh && touch ~/.ssh/authorized_keys && chmod 600 ~/.ssh/authorized_keys && (grep -qxF '{escaped}' ~/.ssh/authorized_keys || printf '%s\\n' '{escaped}' >> ~/.ssh/authorized_keys)"
    );
    let out = conn.exec_capture(&cmd, "", Duration::from_secs(10)).await?;
    conn.close();
    if out.exit_code != 0 {
        bail!(
            "写入远端 authorized_keys 失败 (exit {}): {}",
            out.exit_code,
            out.stderr.trim()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_scans_imports_and_deletes_ssh_keys() {
        let dir = std::env::temp_dir().join(format!("mt-keys-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();

        let created = generate_ssh_key(
            &dir,
            "test_ed25519",
            SshKeyAlgorithm::Ed25519,
            "ops@my-terminal",
            Some("KeyPass#42"),
            false,
        )
        .expect("generate encrypted ed25519 key");

        assert_eq!(created.name, "test_ed25519");
        assert_eq!(created.algorithm, "ED25519");
        assert!(created.encrypted);
        assert!(created.fingerprint.starts_with("SHA256:"));
        assert!(created.public_key_openssh.starts_with("ssh-ed25519 "));
        assert!(created.private_path.exists());
        assert!(created.public_path.exists());

        let mut agent_fps = HashSet::new();
        agent_fps.insert(created.fingerprint.clone());
        let scanned = scan_ssh_keys_in_dir(&dir, &[], &agent_fps);
        assert_eq!(scanned.len(), 1);
        assert!(scanned[0].loaded_in_agent);

        // Import PEM copy under a new name (verifying wrong passphrase is rejected)
        let raw_pem = std::fs::read_to_string(&created.private_path).unwrap();
        assert!(import_ssh_key_from_pem(&dir, "dup_bad", &raw_pem, Some("wrong"), false).is_err());
        let imported =
            import_ssh_key_from_pem(&dir, "imported_key", &raw_pem, Some("KeyPass#42"), false)
                .expect("import encrypted key");
        assert_eq!(imported.fingerprint, created.fingerprint);
        assert!(imported.public_path.exists());

        delete_ssh_key(&imported.private_path, true).unwrap();
        assert!(!imported.private_path.exists());
        assert!(!imported.public_path.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
