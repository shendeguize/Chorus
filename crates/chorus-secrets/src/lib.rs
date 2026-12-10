//! 凭据保险库与设备间端到端加密交换（最小原型，ADR-0015 的凭据同步切面）。
//!
//! - 保险库：本地 `master.key`（32 字节，0600）+ `vault.enc`（ChaCha20-Poly1305 加密的 JSON）
//! - 设备身份：`device.key`（X25519 私钥，0600），公钥可公开
//! - 设备间交换：X25519 临时密钥 → SHA-256 KDF → ChaCha20-Poly1305（HEX 编码的密文包）
//!
//! 注意：这是最小原型；生产需要 KDF 口令派生/门限、UX 配对确认与密钥轮换。

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};

fn aead_key(bytes: &[u8; 32]) -> Key {
    Key::from(*bytes)
}

fn aead_nonce(bytes: &[u8; 12]) -> Nonce {
    Nonce::from(*bytes)
}
use sha2::{Digest, Sha256};
use x25519_dalek::{PublicKey, StaticSecret};

/// 凭据层错误。
#[derive(Debug, thiserror::Error)]
pub enum SecretsError {
    /// 文件系统错误。
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    /// 序列化/反序列化错误。
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    /// 解密失败（密钥/密文不匹配或被篡改）。
    #[error("decrypt failed")]
    Decrypt,
    /// 密文格式错误。
    #[error("bad payload: {0}")]
    BadPayload(String),
    /// 随机数不可用。
    #[error("rng unavailable")]
    Rng,
}

/// 一条凭据（含更新时间，用于冲突合并的 last-write-wins）。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct Entry {
    /// 凭据值。
    pub value: String,
    /// 更新时间（毫秒，0 表示旧格式/未知）。
    #[serde(default)]
    pub updated_ms: u64,
}

/// 合并结果。
#[derive(Debug, Clone, Copy, Default)]
pub struct MergeReport {
    /// 实际写入/覆盖的条目数。
    pub applied: usize,
    /// 冲突数（同时间戳但值不同，保留本地）。
    pub conflicts: usize,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct VaultFile {
    version: u64,
    entries: BTreeMap<String, Entry>,
}

/// 本地凭据保险库。
pub struct Vault {
    dir: PathBuf,
    key: [u8; 32],
    entries: BTreeMap<String, Entry>,
    version: u64,
}

impl Vault {
    /// 打开（或初始化）保险库目录。
    pub fn open(dir: impl AsRef<Path>) -> Result<Self, SecretsError> {
        let dir = dir.as_ref().to_path_buf();
        std::fs::create_dir_all(&dir)?;
        let key_path = dir.join("master.key");
        let key = match std::fs::read_to_string(&key_path) {
            Ok(hex) => {
                let bytes = decode_hex(&hex)
                    .ok_or_else(|| SecretsError::BadPayload("master.key 不是 hex".into()))?;
                bytes
                    .try_into()
                    .map_err(|_| SecretsError::BadPayload("master.key 长度错误".into()))?
            }
            Err(_) => {
                let mut key = [0u8; 32];
                getrandom::fill(&mut key).map_err(|_| SecretsError::Rng)?;
                write_private(&key_path, encode_hex(&key).as_bytes())?;
                key
            }
        };
        let vault_path = dir.join("vault.enc");
        let (entries, version) = match std::fs::read_to_string(&vault_path) {
            Ok(blob) => {
                let plain = decrypt(&key, &blob)?;
                let value: serde_json::Value = serde_json::from_slice(&plain)?;
                match serde_json::from_value::<VaultFile>(value.clone()) {
                    Ok(file) => (file.entries, file.version),
                    Err(_) => {
                        // 兼容旧格式：直接是 entries map（string→string）
                        let legacy: BTreeMap<String, String> = serde_json::from_value(value)?;
                        (
                            legacy
                                .into_iter()
                                .map(|(name, value)| {
                                    (
                                        name,
                                        Entry {
                                            value,
                                            updated_ms: 0,
                                        },
                                    )
                                })
                                .collect(),
                            0,
                        )
                    }
                }
            }
            Err(_) => (BTreeMap::new(), 0),
        };
        Ok(Self {
            dir,
            key,
            entries,
            version,
        })
    }

    /// 设置一条凭据并落盘。
    pub fn set(&mut self, name: &str, value: &str) -> Result<(), SecretsError> {
        self.entries.insert(
            name.to_string(),
            Entry {
                value: value.to_string(),
                updated_ms: now_ms(),
            },
        );
        self.save()
    }

    /// 读取一条凭据。
    pub fn get(&self, name: &str) -> Option<&str> {
        self.entries.get(name).map(|entry| entry.value.as_str())
    }

    /// 列出凭据名（不含值）。
    pub fn list(&self) -> Vec<&str> {
        self.entries.keys().map(String::as_str).collect()
    }

    /// 删除一条凭据。
    pub fn remove(&mut self, name: &str) -> Result<bool, SecretsError> {
        let removed = self.entries.remove(name).is_some();
        if removed {
            self.save()?;
        }
        Ok(removed)
    }

    /// 全部凭据（供导出）。
    pub fn entries(&self) -> &BTreeMap<String, Entry> {
        &self.entries
    }

    /// 合并来自其他设备的凭据（按 updated_ms last-write-wins）。
    pub fn merge(
        &mut self,
        incoming: BTreeMap<String, Entry>,
    ) -> Result<MergeReport, SecretsError> {
        let mut report = MergeReport::default();
        for (name, incoming) in incoming {
            match self.entries.get(&name) {
                None => {
                    self.entries.insert(name, incoming);
                    report.applied += 1;
                }
                Some(current) => {
                    if incoming.updated_ms > current.updated_ms {
                        self.entries.insert(name, incoming);
                        report.applied += 1;
                    } else if incoming.updated_ms == current.updated_ms
                        && incoming.value != current.value
                    {
                        report.conflicts += 1;
                    }
                }
            }
        }
        if report.applied > 0 {
            self.save()?;
        }
        Ok(report)
    }

    /// 合并旧格式（string→string，updated_ms=0）：只填补缺失项。
    pub fn merge_legacy(
        &mut self,
        incoming: BTreeMap<String, String>,
    ) -> Result<MergeReport, SecretsError> {
        self.merge(
            incoming
                .into_iter()
                .map(|(name, value)| {
                    (
                        name,
                        Entry {
                            value,
                            updated_ms: 0,
                        },
                    )
                })
                .collect(),
        )
    }

    /// 保险库目录。
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// 当前版本（每次落盘 +1）。
    pub fn version(&self) -> u64 {
        self.version
    }

    /// 凭据条数。
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 轮换本地主密钥：生成新 key、重加密保险库并记录 rotation.log。
    ///
    /// 返回新的保险库版本号。设备身份（X25519）不变，因此 E2EE 配对关系不受影响。
    pub fn rotate(&mut self) -> Result<u64, SecretsError> {
        let mut new_key = [0u8; 32];
        getrandom::fill(&mut new_key).map_err(|_| SecretsError::Rng)?;
        self.key = new_key;
        write_private(
            &self.dir.join("master.key"),
            encode_hex(&new_key).as_bytes(),
        )?;
        self.save()?;
        let record = serde_json::json!({
            "ts_ms": std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0),
            "version": self.version,
        });
        let mut log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.dir.join("rotation.log"))?;
        use std::io::Write;
        writeln!(log, "{record}")?;
        Ok(self.version)
    }

    /// 主密钥轮换历史（rotation.log 的 JSON 行）。
    pub fn rotation_history(&self) -> Vec<serde_json::Value> {
        std::fs::read_to_string(self.dir.join("rotation.log"))
            .map(|raw| {
                raw.lines()
                    .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                    .collect()
            })
            .unwrap_or_default()
    }

    fn save(&mut self) -> Result<(), SecretsError> {
        self.version = self.version.saturating_add(1);
        let file = VaultFile {
            version: self.version,
            entries: self.entries.clone(),
        };
        let plain = serde_json::to_vec(&file)?;
        let blob = encrypt(&self.key, &plain)?;
        write_private(&self.dir.join("vault.enc"), blob.as_bytes())
    }
}

/// 设备身份（X25519）。
pub struct DeviceIdentity {
    secret: StaticSecret,
    /// Ed25519 签名种子（用于同步包等消息签名）。
    sig_seed: [u8; 32],
}

impl DeviceIdentity {
    /// 从目录加载，缺失时生成（含 Ed25519 签名种子 `device.sig`）。
    pub fn load_or_create(dir: impl AsRef<Path>) -> Result<Self, SecretsError> {
        let dir = dir.as_ref();
        std::fs::create_dir_all(dir)?;
        let sig_path = dir.join("device.sig");
        let sig_seed: [u8; 32] = match std::fs::read_to_string(&sig_path) {
            Ok(hex) => decode_hex(&hex)
                .and_then(|bytes| bytes.try_into().ok())
                .ok_or_else(|| SecretsError::BadPayload("device.sig 不是 32 字节 hex".into()))?,
            Err(_) => {
                let mut seed = [0u8; 32];
                getrandom::fill(&mut seed).map_err(|_| SecretsError::Rng)?;
                write_private(&sig_path, encode_hex(&seed).as_bytes())?;
                seed
            }
        };
        let path = dir.join("device.key");
        let secret = match std::fs::read_to_string(&path) {
            Ok(hex) => {
                let bytes = decode_hex(&hex)
                    .ok_or_else(|| SecretsError::BadPayload("device.key 不是 hex".into()))?;
                let bytes: [u8; 32] = bytes
                    .try_into()
                    .map_err(|_| SecretsError::BadPayload("device.key 长度错误".into()))?;
                StaticSecret::from(bytes)
            }
            Err(_) => {
                let mut bytes = [0u8; 32];
                getrandom::fill(&mut bytes).map_err(|_| SecretsError::Rng)?;
                write_private(&path, encode_hex(&bytes).as_bytes())?;
                StaticSecret::from(bytes)
            }
        };
        Ok(Self { secret, sig_seed })
    }

    /// 公钥（hex）。
    pub fn public_key_hex(&self) -> String {
        encode_hex(PublicKey::from(&self.secret).as_bytes())
    }

    /// Ed25519 验签公钥（hex）。
    pub fn signing_key_hex(&self) -> String {
        encode_hex(
            ed25519_dalek::SigningKey::from_bytes(&self.sig_seed)
                .verifying_key()
                .as_bytes(),
        )
    }

    /// 对消息签名（hex）。
    pub fn sign(&self, message: &[u8]) -> String {
        use ed25519_dalek::Signer;
        let key = ed25519_dalek::SigningKey::from_bytes(&self.sig_seed);
        encode_hex(&key.sign(message).to_bytes())
    }

    /// 解封发给自己设备的密文包。
    pub fn open_sealed(&self, sealed_hex: &str) -> Result<Vec<u8>, SecretsError> {
        let blob = decode_hex(sealed_hex)
            .ok_or_else(|| SecretsError::BadPayload("密文不是 hex".into()))?;
        if blob.len() < 32 + 12 + 16 {
            return Err(SecretsError::BadPayload("密文过短".into()));
        }
        let ephemeral = PublicKey::from(
            <[u8; 32]>::try_from(&blob[..32])
                .map_err(|_| SecretsError::BadPayload("ephemeral key".into()))?,
        );
        let shared = self.secret.diffie_hellman(&ephemeral);
        let key = derive_key(shared.as_bytes());
        let mut nonce_bytes = [0u8; 12];
        nonce_bytes.copy_from_slice(&blob[32..44]);
        let cipher = ChaCha20Poly1305::new(&aead_key(&key));
        cipher
            .decrypt(&aead_nonce(&nonce_bytes), &blob[44..])
            .map_err(|_| SecretsError::Decrypt)
    }
}

/// 用 Ed25519 公钥（hex）验证消息签名（hex）。
pub fn verify_signature(
    public_key_hex: &str,
    signature_hex: &str,
    message: &[u8],
) -> Result<(), SecretsError> {
    let key_bytes = decode_hex(public_key_hex)
        .ok_or_else(|| SecretsError::BadPayload("验签公钥不是 hex".into()))?;
    let key_bytes: [u8; 32] = key_bytes
        .try_into()
        .map_err(|_| SecretsError::BadPayload("验签公钥长度错误".into()))?;
    let signature_bytes =
        decode_hex(signature_hex).ok_or_else(|| SecretsError::BadPayload("签名不是 hex".into()))?;
    let signature_bytes: [u8; 64] = signature_bytes
        .try_into()
        .map_err(|_| SecretsError::BadPayload("签名长度错误".into()))?;
    let verifying_key = ed25519_dalek::VerifyingKey::from_bytes(&key_bytes)
        .map_err(|_| SecretsError::BadPayload("验签公钥无效".into()))?;
    let signature = ed25519_dalek::Signature::from_bytes(&signature_bytes);
    verifying_key
        .verify_strict(message, &signature)
        .map_err(|_| SecretsError::Decrypt)
}

/// 把明文封给目标设备公钥（hex），返回 hex 密文包。
pub fn seal_to(recipient_public_hex: &str, plaintext: &[u8]) -> Result<String, SecretsError> {
    let recipient_bytes = decode_hex(recipient_public_hex)
        .ok_or_else(|| SecretsError::BadPayload("recipient 公钥不是 hex".into()))?;
    let recipient = PublicKey::from(
        <[u8; 32]>::try_from(recipient_bytes.as_slice())
            .map_err(|_| SecretsError::BadPayload("recipient 公钥长度错误".into()))?,
    );
    let mut ephemeral_bytes = [0u8; 32];
    getrandom::fill(&mut ephemeral_bytes).map_err(|_| SecretsError::Rng)?;
    let ephemeral_secret = StaticSecret::from(ephemeral_bytes);
    let shared = ephemeral_secret.diffie_hellman(&recipient);
    let key = derive_key(shared.as_bytes());

    let mut nonce_bytes = [0u8; 12];
    getrandom::fill(&mut nonce_bytes).map_err(|_| SecretsError::Rng)?;
    let cipher = ChaCha20Poly1305::new(&aead_key(&key));
    let ciphertext = cipher
        .encrypt(&aead_nonce(&nonce_bytes), plaintext)
        .map_err(|_| SecretsError::Decrypt)?;

    let mut blob = Vec::with_capacity(32 + 12 + ciphertext.len());
    blob.extend_from_slice(PublicKey::from(&ephemeral_secret).as_bytes());
    blob.extend_from_slice(&nonce_bytes);
    blob.extend_from_slice(&ciphertext);
    Ok(encode_hex(&blob))
}

/// 两设备配对短码（SAS）：双方用各自公钥计算，结果一致，用于带外比对防中间人。
///
/// 码 = SHA-256("chorus-pairing-v1" || 较小公钥 || 较大公钥) 的 6 位数字。
pub fn pairing_code(public_a_hex: &str, public_b_hex: &str) -> Result<String, SecretsError> {
    let mut a = decode_hex(public_a_hex)
        .ok_or_else(|| SecretsError::BadPayload("公钥 A 不是 hex".into()))?;
    let mut b = decode_hex(public_b_hex)
        .ok_or_else(|| SecretsError::BadPayload("公钥 B 不是 hex".into()))?;
    if a.len() != 32 || b.len() != 32 {
        return Err(SecretsError::BadPayload("公钥长度应为 32 字节".into()));
    }
    if a > b {
        std::mem::swap(&mut a, &mut b);
    }
    let mut hasher = Sha256::new();
    hasher.update(b"chorus-pairing-v1");
    hasher.update(&a);
    hasher.update(&b);
    let digest = hasher.finalize();
    let value = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]) % 1_000_000;
    Ok(format!("{value:06}"))
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn derive_key(shared: &[u8; 32]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"chorus-secrets-v1");
    hasher.update(shared);
    hasher.finalize().into()
}

fn encrypt(key: &[u8; 32], plaintext: &[u8]) -> Result<String, SecretsError> {
    let mut nonce_bytes = [0u8; 12];
    getrandom::fill(&mut nonce_bytes).map_err(|_| SecretsError::Rng)?;
    let cipher = ChaCha20Poly1305::new(&aead_key(key));
    let ciphertext = cipher
        .encrypt(&aead_nonce(&nonce_bytes), plaintext)
        .map_err(|_| SecretsError::Decrypt)?;
    let mut blob = Vec::with_capacity(12 + ciphertext.len());
    blob.extend_from_slice(&nonce_bytes);
    blob.extend_from_slice(&ciphertext);
    Ok(encode_hex(&blob))
}

fn decrypt(key: &[u8; 32], blob_hex: &str) -> Result<Vec<u8>, SecretsError> {
    let blob = decode_hex(blob_hex.trim())
        .ok_or_else(|| SecretsError::BadPayload("vault 不是 hex".into()))?;
    if blob.len() < 12 + 16 {
        return Err(SecretsError::BadPayload("vault 过短".into()));
    }
    let cipher = ChaCha20Poly1305::new(&aead_key(key));
    cipher
        .decrypt(
            &aead_nonce(&blob[..12].try_into().expect("nonce length")),
            &blob[12..],
        )
        .map_err(|_| SecretsError::Decrypt)
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<(), SecretsError> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(path)?;
        file.write_all(bytes)?;
        file.flush()?;
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, bytes)?;
    }
    Ok(())
}

fn encode_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn decode_hex(input: &str) -> Option<Vec<u8>> {
    let input = input.trim();
    if input.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(input.len() / 2);
    for pair in input.as_bytes().chunks(2) {
        let high = (pair[0] as char).to_digit(16)?;
        let low = (pair[1] as char).to_digit(16)?;
        out.push((high * 16 + low) as u8);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_dir(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "chorus-secrets-{}-{}-{tag}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    #[test]
    fn vault_roundtrip_and_not_plaintext() {
        let dir = tmp_dir("vault");
        {
            let mut vault = Vault::open(&dir).expect("open");
            vault.set("openai.key", "sk-super-secret").expect("set");
            assert_eq!(vault.get("openai.key"), Some("sk-super-secret"));
        }
        let raw = std::fs::read_to_string(dir.join("vault.enc")).expect("read");
        assert!(!raw.contains("sk-super-secret"), "不应明文存储");

        let vault = Vault::open(&dir).expect("reopen");
        assert_eq!(vault.get("openai.key"), Some("sk-super-secret"));
        assert_eq!(vault.list(), vec!["openai.key"]);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn tampered_vault_is_rejected() {
        let dir = tmp_dir("tamper");
        let mut vault = Vault::open(&dir).expect("open");
        vault.set("k", "v").expect("set");
        let mut raw = std::fs::read_to_string(dir.join("vault.enc")).expect("read");
        // 翻转最后一个 hex 字符
        let last = raw.pop().unwrap();
        raw.push(if last == '0' { '1' } else { '0' });
        std::fs::write(dir.join("vault.enc"), raw).expect("write");
        assert!(Vault::open(&dir).is_err(), "篡改应导致解密失败");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn merge_is_last_write_wins_and_counts_conflicts() {
        let dir = tmp_dir("merge");
        let mut vault = Vault::open(&dir).expect("open");
        vault.set("k", "local").expect("set");
        let current = vault.entries()["k"].clone();

        let mut older = BTreeMap::new();
        older.insert(
            "k".to_string(),
            Entry {
                value: "older".to_string(),
                updated_ms: current.updated_ms.saturating_sub(10),
            },
        );
        let report = vault.merge(older).expect("merge older");
        assert_eq!(report.applied, 0);
        assert_eq!(vault.get("k"), Some("local"));

        let mut newer = BTreeMap::new();
        newer.insert(
            "k".to_string(),
            Entry {
                value: "newer".to_string(),
                updated_ms: current.updated_ms + 10,
            },
        );
        let report = vault.merge(newer).expect("merge newer");
        assert_eq!(report.applied, 1);
        assert_eq!(vault.get("k"), Some("newer"));

        let latest = vault.entries()["k"].clone();
        let mut same_ts = BTreeMap::new();
        same_ts.insert(
            "k".to_string(),
            Entry {
                value: "conflicting".to_string(),
                updated_ms: latest.updated_ms,
            },
        );
        let report = vault.merge(same_ts).expect("merge conflict");
        assert_eq!(report.conflicts, 1);
        assert_eq!(vault.get("k"), Some("newer"), "同时间戳保留本地值");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn rotation_preserves_entries_and_changes_key() {
        let dir = tmp_dir("rotate");
        let mut vault = Vault::open(&dir).expect("open");
        vault.set("k", "v").expect("set");
        let version_before = vault.version();
        let key_before = std::fs::read_to_string(dir.join("master.key")).expect("key");
        vault.rotate().expect("rotate");
        assert!(vault.version() > version_before);
        assert_ne!(
            std::fs::read_to_string(dir.join("master.key")).expect("key"),
            key_before,
            "轮换后主密钥应变化"
        );
        let reopened = Vault::open(&dir).expect("reopen");
        assert_eq!(reopened.get("k"), Some("v"), "轮换后凭据仍可解密");
        assert!(dir.join("rotation.log").exists(), "应记录 rotation.log");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn device_signature_roundtrip_and_tamper() {
        let dir = tmp_dir("sig");
        let identity = DeviceIdentity::load_or_create(&dir).expect("identity");
        let message = b"chorus sync bundle";
        let signature = identity.sign(message);
        verify_signature(&identity.signing_key_hex(), &signature, message).expect("verify");
        assert!(verify_signature(&identity.signing_key_hex(), &signature, b"tampered").is_err());
        let other = DeviceIdentity::load_or_create(tmp_dir("sig-other")).expect("other");
        assert!(verify_signature(&other.signing_key_hex(), &signature, message).is_err());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn pairing_code_is_symmetric_and_distinct() {
        let alice = DeviceIdentity::load_or_create(tmp_dir("sas-a")).expect("a");
        let bob = DeviceIdentity::load_or_create(tmp_dir("sas-b")).expect("b");
        let carol = DeviceIdentity::load_or_create(tmp_dir("sas-c")).expect("c");
        let ab = pairing_code(&alice.public_key_hex(), &bob.public_key_hex()).expect("ab");
        let ba = pairing_code(&bob.public_key_hex(), &alice.public_key_hex()).expect("ba");
        assert_eq!(ab, ba, "双方计算的短码应一致");
        assert_eq!(ab.len(), 6);
        let ac = pairing_code(&alice.public_key_hex(), &carol.public_key_hex()).expect("ac");
        assert_ne!(ab, ac, "不同设备对短码应不同（极高概率）");
    }

    #[test]
    fn sealed_transfer_roundtrip() {
        let alice = tmp_dir("alice");
        let bob = tmp_dir("bob");
        let a = DeviceIdentity::load_or_create(&alice).expect("a");
        let b = DeviceIdentity::load_or_create(&bob).expect("b");

        let payload = b"api-key-123";
        let sealed = seal_to(&b.public_key_hex(), payload).expect("seal");
        assert!(!sealed.contains("api-key-123"), "密文不应含明文");
        let opened = b.open_sealed(&sealed).expect("open");
        assert_eq!(opened, payload);

        // 其他设备无法解封
        assert!(a.open_sealed(&sealed).is_err());
        std::fs::remove_dir_all(alice).ok();
        std::fs::remove_dir_all(bob).ok();
    }
}
