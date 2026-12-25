use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use aes_gcm::{
    Aes256Gcm, Nonce,
    aead::{Aead, Key, KeyInit},
};
use anyhow::{Context, Result, anyhow, bail};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use chrono::Utc;
use parking_lot::RwLock;
use pbkdf2::pbkdf2_hmac_array;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use term_core::Parsed;

use crate::profile::{SshHostGroup, SshHostProfile};

const VAULT_VERSION: u32 = 1;
const BACKUP_FORMAT: &str = "my-terminal-encrypted-backup-v1";
const MASTER_KDF_ITERS: u32 = 120_000;
const LOCAL_DEFAULT_KDF_ITERS: u32 = 10_000;
const LOCAL_DEFAULT_PASS: &str = "my-terminal-local-vault-default-v1";
/// What the vault is called when the user has to be told about its file.
const VAULT_CONTENTS: &str = "密码保险库";

/// Current lock state of the local encrypted credential vault (`~/.config/my-terminal/vault.json`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VaultStatus {
    /// No Master Password set yet (secrets are still saved locally in `vault.json`,
    /// and user can set a Master Password at any time to protect & portably export them).
    Unprotected,
    /// Protected by a user-chosen Master Password, currently locked (decrypted secrets not in RAM).
    Locked,
    /// Protected by a user-chosen Master Password and unlocked in memory for this session.
    Unlocked,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VaultPayload {
    pub passwords: BTreeMap<String, String>,
    pub totp_secrets: BTreeMap<String, String>,
    pub key_passphrases: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct VaultFile {
    version: u32,
    master_protected: bool,
    kdf_iterations: u32,
    salt_b64: String,
    nonce_b64: String,
    ciphertext_b64: String,
}

/// Portable AES-256-GCM encrypted backup containing ALL host groups, host profiles
/// (SSH / Bastion / JumpServer / RDP), passwords, and TOTP secrets.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EncryptedBackupFile {
    pub format: String,
    pub exported_at: String,
    pub kdf_iterations: u32,
    pub salt_b64: String,
    pub nonce_b64: String,
    pub ciphertext_b64: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BackupPayload {
    pub groups: Vec<SshHostGroup>,
    pub hosts: Vec<SshHostProfile>,
    pub passwords: BTreeMap<String, String>,
    pub totp_secrets: BTreeMap<String, String>,
    pub key_passphrases: BTreeMap<String, String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EncryptedImportSummary {
    pub added: usize,
    pub updated: usize,
    pub secrets_restored: usize,
}

struct VaultRuntime {
    path: PathBuf,
    status: VaultStatus,
    /// Derived 256-bit AES key cached in memory while unlocked (dropped on lock).
    key: Option<[u8; 32]>,
    /// Salt matching `key` so subsequent writes reuse the same derived key without re-running PBKDF2.
    salt: Option<[u8; 16]>,
    iters: u32,
    payload: VaultPayload,
}

impl VaultRuntime {
    fn open(path: PathBuf) -> Self {
        let mut rt = Self {
            path,
            status: VaultStatus::Unprotected,
            key: None,
            salt: None,
            iters: LOCAL_DEFAULT_KDF_ITERS,
            payload: VaultPayload::default(),
        };
        rt.reload_from_disk();
        rt
    }

    fn reload_from_disk(&mut self) {
        let file = term_core::load_config(&self.path, VAULT_CONTENTS, |raw| {
            let Ok(vf) = serde_json::from_str::<VaultFile>(raw) else {
                return Parsed::Damaged;
            };
            if vf.master_protected {
                // Without the password there is no telling whether the rest is fine.
                return Parsed::Unsure((vf.kdf_iterations, None));
            }
            let opened = decrypt_vault_file(&vf, LOCAL_DEFAULT_PASS).ok();
            opened
                .map(|opened| (vf.kdf_iterations, Some(opened)))
                .into()
        });
        self.status = VaultStatus::Unprotected;
        self.key = None;
        self.salt = None;
        self.iters = LOCAL_DEFAULT_KDF_ITERS;
        self.payload = VaultPayload::default();
        match file {
            None => {}
            Some((iters, None)) => {
                self.status = VaultStatus::Locked;
                self.iters = iters;
            }
            Some((iters, Some((salt, key, payload)))) => {
                self.salt = Some(salt);
                self.key = Some(key);
                self.iters = iters;
                self.payload = payload;
            }
        }
    }

    fn save_current(&mut self) -> Result<()> {
        if self.status == VaultStatus::Locked {
            bail!("本地凭证保险库已锁定，请先输入主密码解锁");
        }
        let master_protected = self.status == VaultStatus::Unlocked;
        let (salt, key, iters) = if let (Some(s), Some(k)) = (self.salt, self.key) {
            (s, k, self.iters)
        } else {
            // Initialize a fresh local-default envelope when no master password is set yet
            let mut salt = [0u8; 16];
            fill_random(&mut salt)?;
            let iters = LOCAL_DEFAULT_KDF_ITERS;
            let key = derive_key(LOCAL_DEFAULT_PASS, &salt, iters);
            self.salt = Some(salt);
            self.key = Some(key);
            self.iters = iters;
            (salt, key, iters)
        };

        let mut nonce_bytes = [0u8; 12];
        fill_random(&mut nonce_bytes)?;
        let plaintext = serde_json::to_vec(&self.payload)?;
        let ciphertext = encrypt_aes_gcm(&key, &nonce_bytes, &plaintext)?;

        let vf = VaultFile {
            version: VAULT_VERSION,
            master_protected,
            kdf_iterations: iters,
            salt_b64: B64.encode(salt),
            nonce_b64: B64.encode(nonce_bytes),
            ciphertext_b64: B64.encode(ciphertext),
        };
        term_core::save_config(&self.path, &serde_json::to_string_pretty(&vf)?, true)?;
        Ok(())
    }

    fn unlock(&mut self, master_password: &str) -> Result<()> {
        if master_password.is_empty() {
            bail!("请输入主密码");
        }
        let raw = std::fs::read_to_string(&self.path)
            .with_context(|| format!("读取本地保险库失败：{}", self.path.display()))?;
        let vf: VaultFile = serde_json::from_str(&raw).context("本地保险库文件格式损坏")?;
        if !vf.master_protected {
            self.reload_from_disk();
            return Ok(());
        }
        let open = |raw: &str| {
            let vf: VaultFile = serde_json::from_str(raw).ok()?;
            let opened = decrypt_vault_file(&vf, master_password).ok()?;
            Some((vf.kdf_iterations, opened))
        };
        let (iters, (salt, key, payload)) = match open(&raw) {
            Some(opened) => {
                term_core::remember_config(&self.path, &raw);
                opened
            }
            // If the password fits the copy, it is the file that is wrong.
            None => term_core::restore_config_if_copy_fits(&self.path, VAULT_CONTENTS, open)
                .ok_or_else(|| anyhow!("主密码错误，无法解锁本地保险库"))?,
        };
        self.status = VaultStatus::Unlocked;
        self.salt = Some(salt);
        self.key = Some(key);
        self.iters = iters;
        self.payload = payload;
        Ok(())
    }

    fn lock(&mut self) {
        if self.status == VaultStatus::Unlocked {
            self.status = VaultStatus::Locked;
            self.key = None;
            self.salt = None;
            self.payload = VaultPayload::default();
        }
    }

    fn set_master_password(
        &mut self,
        current_password: Option<&str>,
        new_password: &str,
    ) -> Result<()> {
        if new_password.chars().count() < 4 {
            bail!("主密码长度至少需要 4 位");
        }
        // If already protected by a master password, verify current password first
        if self.status == VaultStatus::Locked {
            let cur = current_password.ok_or_else(|| anyhow!("请先输入当前主密码"))?;
            self.unlock(cur)?;
        } else if self.status == VaultStatus::Unlocked {
            let cur = current_password.ok_or_else(|| anyhow!("请输入当前主密码以验证身份"))?;
            let raw = std::fs::read_to_string(&self.path)?;
            let vf: VaultFile = serde_json::from_str(&raw)?;
            decrypt_vault_file(&vf, cur).map_err(|_| anyhow!("当前主密码不正确"))?;
        }

        let mut new_salt = [0u8; 16];
        fill_random(&mut new_salt)?;
        let new_key = derive_key(new_password, &new_salt, MASTER_KDF_ITERS);
        self.status = VaultStatus::Unlocked;
        self.salt = Some(new_salt);
        self.key = Some(new_key);
        self.iters = MASTER_KDF_ITERS;
        self.save_current()
    }
}

static GLOBAL_VAULT: OnceLock<RwLock<VaultRuntime>> = OnceLock::new();

fn vault_lock_ref() -> &'static RwLock<VaultRuntime> {
    GLOBAL_VAULT.get_or_init(|| RwLock::new(VaultRuntime::open(vault_path())))
}

pub fn vault_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("my-terminal")
        .join("vault.json")
}

pub fn vault_status() -> VaultStatus {
    vault_lock_ref().read().status
}

/// Returns `(saved_passwords_count, saved_totp_count)` when unlocked/unprotected, or `(0, 0)` while locked.
pub fn vault_counts() -> (usize, usize) {
    let rt = vault_lock_ref().read();
    if rt.status == VaultStatus::Locked {
        (0, 0)
    } else {
        (rt.payload.passwords.len(), rt.payload.totp_secrets.len())
    }
}

pub fn vault_unlock(master_password: &str) -> Result<()> {
    vault_lock_ref().write().unlock(master_password)
}

pub fn vault_lock() {
    vault_lock_ref().write().lock();
}

pub fn vault_set_master_password(current_password: Option<&str>, new_password: &str) -> Result<()> {
    vault_lock_ref()
        .write()
        .set_master_password(current_password, new_password)
}

pub fn vault_snapshot_payload() -> Result<VaultPayload> {
    let rt = vault_lock_ref().read();
    if rt.status == VaultStatus::Locked {
        bail!("本地凭证保险库已锁定，请先解锁后再导出含密码备份");
    }
    Ok(rt.payload.clone())
}

pub fn store_password(profile_id: &str, secret: &str) -> Result<()> {
    let mut rt = vault_lock_ref().write();
    if rt.status == VaultStatus::Locked {
        bail!("本地凭证保险库已锁定，请先输入主密码解锁后再保存密码");
    }
    if secret.is_empty() {
        rt.payload.passwords.remove(profile_id);
    } else {
        rt.payload
            .passwords
            .insert(profile_id.to_string(), secret.to_string());
    }
    rt.save_current()
}

pub fn load_password(profile_id: &str) -> Option<String> {
    let rt = vault_lock_ref().read();
    if rt.status == VaultStatus::Locked {
        return None;
    }
    rt.payload
        .passwords
        .get(profile_id)
        .filter(|s| !s.is_empty())
        .cloned()
}

pub fn store_totp(host_id: &str, cleaned_base32: &str) -> Result<()> {
    let mut rt = vault_lock_ref().write();
    if rt.status == VaultStatus::Locked {
        bail!("本地凭证保险库已锁定，请先解锁后再保存 TOTP 密钥");
    }
    if cleaned_base32.is_empty() {
        rt.payload.totp_secrets.remove(host_id);
    } else {
        rt.payload
            .totp_secrets
            .insert(host_id.to_string(), cleaned_base32.to_string());
    }
    rt.save_current()
}

pub fn load_totp(host_id: &str) -> Option<String> {
    let rt = vault_lock_ref().read();
    if rt.status == VaultStatus::Locked {
        return None;
    }
    rt.payload
        .totp_secrets
        .get(host_id)
        .filter(|s| !s.is_empty())
        .cloned()
}

pub fn delete_totp(host_id: &str) -> Result<()> {
    let mut rt = vault_lock_ref().write();
    if rt.status == VaultStatus::Locked {
        return Ok(());
    }
    if rt.payload.totp_secrets.remove(host_id).is_some() {
        rt.save_current()?;
    }
    Ok(())
}

/// Removes what is saved for hosts. It stays where it is as long as the vault is locked.
pub fn forget_hosts(ids: &HashSet<String>) -> Result<()> {
    let mut rt = vault_lock_ref().write();
    if rt.status == VaultStatus::Locked {
        return Ok(());
    }
    let count = |payload: &VaultPayload| payload.passwords.len() + payload.totp_secrets.len();
    let before = count(&rt.payload);
    rt.payload.passwords.retain(|id, _| !ids.contains(id));
    rt.payload.totp_secrets.retain(|id, _| !ids.contains(id));
    match count(&rt.payload) == before {
        true => Ok(()),
        false => rt.save_current(),
    }
}

fn normalize_key_vault_id(key_path: &Path) -> String {
    std::fs::canonicalize(key_path)
        .unwrap_or_else(|_| key_path.to_path_buf())
        .to_string_lossy()
        .to_string()
}

pub fn store_key_passphrase(key_path: &Path, passphrase: &str) -> Result<()> {
    let mut rt = vault_lock_ref().write();
    if rt.status == VaultStatus::Locked {
        bail!("本地凭证保险库已锁定，请先解锁后再保存私钥口令");
    }
    let id = normalize_key_vault_id(key_path);
    if passphrase.is_empty() {
        rt.payload.key_passphrases.remove(&id);
    } else {
        rt.payload
            .key_passphrases
            .insert(id, passphrase.to_string());
    }
    rt.save_current()
}

pub fn load_key_passphrase(key_path: &Path) -> Option<String> {
    let rt = vault_lock_ref().read();
    if rt.status == VaultStatus::Locked {
        return None;
    }
    let id = normalize_key_vault_id(key_path);
    rt.payload
        .key_passphrases
        .get(&id)
        .or_else(|| {
            let raw = key_path.to_string_lossy();
            rt.payload.key_passphrases.get(raw.as_ref())
        })
        .filter(|s| !s.is_empty())
        .cloned()
}

pub fn delete_key_passphrase(key_path: &Path) -> Result<()> {
    let mut rt = vault_lock_ref().write();
    if rt.status == VaultStatus::Locked {
        return Ok(());
    }
    let id = normalize_key_vault_id(key_path);
    let raw = key_path.to_string_lossy().to_string();
    let r1 = rt.payload.key_passphrases.remove(&id).is_some();
    let r2 = rt.payload.key_passphrases.remove(&raw).is_some();
    if r1 || r2 {
        rt.save_current()?;
    }
    Ok(())
}

/// Bulk-merge restored credentials from an encrypted backup into the local vault in one atomic save.
pub fn merge_restored_secrets(
    passwords: BTreeMap<String, String>,
    totp_secrets: BTreeMap<String, String>,
    key_passphrases: BTreeMap<String, String>,
) -> Result<usize> {
    let mut rt = vault_lock_ref().write();
    if rt.status == VaultStatus::Locked {
        bail!("本地凭证保险库已锁定，请先解锁后再导入加密备份");
    }
    let mut count = 0usize;
    for (id, pw) in passwords {
        if !pw.is_empty() {
            rt.payload.passwords.insert(id, pw);
            count += 1;
        }
    }
    for (id, sec) in totp_secrets {
        if !sec.is_empty() {
            rt.payload.totp_secrets.insert(id, sec);
            count += 1;
        }
    }
    for (id, pp) in key_passphrases {
        if !pp.is_empty() {
            rt.payload.key_passphrases.insert(id, pp);
            count += 1;
        }
    }
    if count > 0 {
        rt.save_current()?;
    }
    Ok(count)
}

/// Encrypt a portable backup bundle (groups + hosts + passwords + TOTP secrets) with AES-256-GCM.
pub fn encrypt_backup_payload(payload: &BackupPayload, passphrase: &str) -> Result<String> {
    if passphrase.chars().count() < 4 {
        bail!("备份加密密码长度至少需要 4 位");
    }
    let mut salt = [0u8; 16];
    let mut nonce = [0u8; 12];
    fill_random(&mut salt)?;
    fill_random(&mut nonce)?;
    let key = derive_key(passphrase, &salt, MASTER_KDF_ITERS);
    let plaintext = serde_json::to_vec(payload)?;
    let ciphertext = encrypt_aes_gcm(&key, &nonce, &plaintext)?;

    let file = EncryptedBackupFile {
        format: BACKUP_FORMAT.to_string(),
        exported_at: Utc::now().to_rfc3339(),
        kdf_iterations: MASTER_KDF_ITERS,
        salt_b64: B64.encode(salt),
        nonce_b64: B64.encode(nonce),
        ciphertext_b64: B64.encode(ciphertext),
    };
    Ok(serde_json::to_string_pretty(&file)?)
}

/// Returns `true` if `raw` is a `my-terminal-encrypted-backup-v1` encrypted backup JSON.
pub fn is_encrypted_backup_str(raw: &str) -> bool {
    let trimmed = raw.trim();
    if !trimmed.starts_with('{') {
        return false;
    }
    serde_json::from_str::<EncryptedBackupFile>(trimmed).is_ok_and(|f| f.format == BACKUP_FORMAT)
}

/// Decrypt a portable `my-terminal-encrypted-backup-v1` bundle with `passphrase`.
pub fn decrypt_backup_payload(raw: &str, passphrase: &str) -> Result<BackupPayload> {
    if passphrase.is_empty() {
        bail!("请输入加密备份密码");
    }
    let file: EncryptedBackupFile =
        serde_json::from_str(raw.trim()).context("无效的加密备份文件格式")?;
    if file.format != BACKUP_FORMAT {
        bail!("不支持的加密备份版本：{}", file.format);
    }
    let salt = decode_fixed::<16>(&file.salt_b64)?;
    let nonce = decode_fixed::<12>(&file.nonce_b64)?;
    let ciphertext = B64.decode(&file.ciphertext_b64).context("密文解码失败")?;
    let key = derive_key(passphrase, &salt, file.kdf_iterations);
    let plaintext = decrypt_aes_gcm(&key, &nonce, &ciphertext)
        .map_err(|_| anyhow!("解密失败：备份密码不正确或文件已损坏"))?;
    let payload: BackupPayload = serde_json::from_slice(&plaintext).context("解析备份数据失败")?;
    Ok(payload)
}

fn derive_key(passphrase: &str, salt: &[u8], iterations: u32) -> [u8; 32] {
    pbkdf2_hmac_array::<Sha256, 32>(passphrase.as_bytes(), salt, iterations.max(1))
}

fn fill_random(dest: &mut [u8]) -> Result<()> {
    getrandom::fill(dest).map_err(|e| anyhow!("系统随机数生成失败：{e}"))
}

fn encrypt_aes_gcm(
    key_bytes: &[u8; 32],
    nonce_bytes: &[u8; 12],
    plaintext: &[u8],
) -> Result<Vec<u8>> {
    let key = Key::<Aes256Gcm>::from(*key_bytes);
    let cipher = Aes256Gcm::new(&key);
    let nonce = Nonce::from(*nonce_bytes);
    cipher
        .encrypt(&nonce, plaintext)
        .map_err(|_| anyhow!("AES-256-GCM 加密失败"))
}

fn decrypt_aes_gcm(
    key_bytes: &[u8; 32],
    nonce_bytes: &[u8; 12],
    ciphertext: &[u8],
) -> Result<Vec<u8>> {
    let key = Key::<Aes256Gcm>::from(*key_bytes);
    let cipher = Aes256Gcm::new(&key);
    let nonce = Nonce::from(*nonce_bytes);
    cipher
        .decrypt(&nonce, ciphertext)
        .map_err(|_| anyhow!("AES-256-GCM 解密校验失败"))
}

fn decrypt_vault_file(
    vf: &VaultFile,
    passphrase: &str,
) -> Result<([u8; 16], [u8; 32], VaultPayload)> {
    let salt = decode_fixed::<16>(&vf.salt_b64)?;
    let nonce = decode_fixed::<12>(&vf.nonce_b64)?;
    let ciphertext = B64.decode(&vf.ciphertext_b64).context("保险库密文损坏")?;
    let key = derive_key(passphrase, &salt, vf.kdf_iterations);
    let plaintext = decrypt_aes_gcm(&key, &nonce, &ciphertext)?;
    let payload: VaultPayload = serde_json::from_slice(&plaintext)?;
    Ok((salt, key, payload))
}

fn decode_fixed<const N: usize>(b64: &str) -> Result<[u8; N]> {
    let bytes = B64.decode(b64).context("Base64 字段解码失败")?;
    bytes
        .try_into()
        .map_err(|_| anyhow!("加密参数长度无效（期望 {N} 字节）"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vault_master_password_lock_unlock_and_change_work() {
        let dir = std::env::temp_dir().join(format!("mt-vault-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("vault.json");

        let mut rt = VaultRuntime::open(path.clone());
        assert_eq!(rt.status, VaultStatus::Unprotected);
        rt.payload
            .passwords
            .insert("h1".into(), "super-secret".into());
        rt.payload
            .totp_secrets
            .insert("h1".into(), "JBSWY3DPEHPK3PXP".into());
        rt.save_current().unwrap();

        // Set Master Password
        rt.set_master_password(None, "Master#2026").unwrap();
        assert_eq!(rt.status, VaultStatus::Unlocked);

        // Lock wipes RAM copy and blocks writes
        rt.lock();
        assert_eq!(rt.status, VaultStatus::Locked);
        assert!(rt.payload.passwords.is_empty());
        assert!(rt.save_current().is_err());

        // Reopen from disk starts Locked; wrong password fails; right password restores secrets
        let mut reopened = VaultRuntime::open(path.clone());
        assert_eq!(reopened.status, VaultStatus::Locked);
        assert!(reopened.unlock("wrong-pass").is_err());
        reopened.unlock("Master#2026").unwrap();
        assert_eq!(reopened.status, VaultStatus::Unlocked);
        assert_eq!(
            reopened.payload.passwords.get("h1").map(String::as_str),
            Some("super-secret")
        );

        // Change Master Password
        assert!(
            reopened
                .set_master_password(Some("wrong"), "NewPass#99")
                .is_err()
        );
        reopened
            .set_master_password(Some("Master#2026"), "NewPass#99")
            .unwrap();
        reopened.lock();
        assert!(reopened.unlock("Master#2026").is_err());
        reopened.unlock("NewPass#99").unwrap();
        assert_eq!(
            reopened.payload.totp_secrets.get("h1").map(String::as_str),
            Some("JBSWY3DPEHPK3PXP")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn passwords_outlast_a_damaged_file() {
        let dir = std::env::temp_dir().join(format!("mt-vault-damage-{}", uuid::Uuid::new_v4()));
        let path = dir.join("vault.json");
        let copy = dir.join("vault.json.bak");
        let secret = |rt: &VaultRuntime| rt.payload.passwords.get("h1").cloned();
        let broken = || {
            let files = std::fs::read_dir(&dir).unwrap();
            files
                .filter(|f| {
                    let name = f.as_ref().unwrap().file_name();
                    name.to_string_lossy().contains(".broken-")
                })
                .count()
        };

        let mut rt = VaultRuntime::open(path.clone());
        rt.payload.passwords.insert("h1".into(), "first".into());
        rt.save_current().unwrap();
        let unprotected = std::fs::read_to_string(&path).unwrap();

        // Cut short by a power failure.
        std::fs::write(&path, &unprotected[..unprotected.len() / 2]).unwrap();
        let mut rt = VaultRuntime::open(path.clone());
        assert_eq!(secret(&rt).as_deref(), Some("first"));
        assert_eq!(broken(), 1);

        // Nothing that opens without the master password may be left behind.
        rt.set_master_password(None, "Master#2026").unwrap();
        assert_eq!(
            std::fs::read_to_string(&copy).unwrap(),
            std::fs::read_to_string(&path).unwrap()
        );

        // A damaged secret looks like a wrong password, but the copy knows better.
        let intact = std::fs::read_to_string(&path).unwrap();
        let mut file: VaultFile = serde_json::from_str(&intact).unwrap();
        file.ciphertext_b64 = B64.encode([7u8; 80]);
        std::fs::write(&path, serde_json::to_string(&file).unwrap()).unwrap();
        let mut rt = VaultRuntime::open(path.clone());
        assert_eq!(rt.status, VaultStatus::Locked);
        assert!(rt.unlock("wrong").is_err());
        assert_eq!(broken(), 1);
        rt.unlock("Master#2026").unwrap();
        assert_eq!(secret(&rt).as_deref(), Some("first"));
        assert_eq!(broken(), 2);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), intact);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn encrypted_backup_bundle_roundtrips_and_rejects_wrong_passphrase() {
        let mut payload = BackupPayload::default();
        payload
            .hosts
            .push(SshHostProfile::new("prod-db", "10.0.0.5", "root"));
        payload.passwords.insert("id-1".into(), "P@ssw0rd!".into());
        payload
            .totp_secrets
            .insert("id-1".into(), "JBSWY3DPEHPK3PXP".into());

        let json = encrypt_backup_payload(&payload, "ExportPass#1").unwrap();
        assert!(is_encrypted_backup_str(&json));
        assert!(!json.contains("P@ssw0rd!"));
        assert!(!json.contains("10.0.0.5"));

        assert!(decrypt_backup_payload(&json, "wrong").is_err());
        let restored = decrypt_backup_payload(&json, "ExportPass#1").unwrap();
        assert_eq!(restored.hosts.len(), 1);
        assert_eq!(restored.hosts[0].host, "10.0.0.5");
        assert_eq!(
            restored.passwords.get("id-1").map(String::as_str),
            Some("P@ssw0rd!")
        );
        assert_eq!(
            restored.totp_secrets.get("id-1").map(String::as_str),
            Some("JBSWY3DPEHPK3PXP")
        );
    }
}
