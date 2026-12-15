//! TCP 控制面的鉴权：配对码换设备 token，token 以 SHA-256 摘要落盘。
//!
//! 设计（ADR-0015 的 MVP 切面）：
//! - Unix socket 依赖文件权限，视为本地可信，不强制 token；
//! - TCP 必须 `hello`（已有 token）或 `pair`（一次性配对码换 token）；
//! - 设备 token 只存摘要，服务端不保存明文；配对码 10 分钟过期、一次性；
//! - 设备可按 id 前缀吊销（`devices` / `device-revoke`）。

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// 鉴权错误。
#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    /// 配对码无效或已过期。
    #[error("invalid or expired pairing code")]
    InvalidCode,
    /// 找不到设备。
    #[error("device not found: {0}")]
    NotFound(String),
    /// id 前缀匹配到多个设备。
    #[error("ambiguous device id prefix: {0}")]
    Ambiguous(String),
    /// 文件系统错误。
    #[error("auth storage error: {0}")]
    Io(#[from] std::io::Error),
    /// 随机数不可用。
    #[error("rng unavailable")]
    Rng,
}

struct Pairing {
    code: String,
    expires: Instant,
}

/// 一个已注册设备（只保存 token 摘要）。
#[derive(Debug, Clone, Serialize, Deserialize)]
struct DeviceToken {
    hash: String,
    name: String,
    created_at_ms: u64,
}

/// 设备列表项（id 为摘要前缀，够用且不泄露 token）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceInfo {
    /// 摘要前缀（12 hex），用于吊销。
    pub id: String,
    /// 设备名。
    pub name: String,
    /// 注册时间（毫秒）。
    pub created_at_ms: u64,
}

/// 设备 token 注册表 + 一次性配对码。
pub struct Auth {
    path: PathBuf,
    devices: Mutex<Vec<DeviceToken>>,
    pairing: Mutex<Option<Pairing>>,
}

#[derive(Serialize, Deserialize)]
struct StorageV2 {
    version: u32,
    devices: Vec<DeviceToken>,
}

impl Auth {
    /// 打开（或创建）数据目录下的 token 存储。
    pub fn open(data_dir: &Path) -> Result<Self, AuthError> {
        std::fs::create_dir_all(data_dir)?;
        let path = data_dir.join("tokens.json");
        let mut devices = Vec::new();
        if let Ok(raw) = std::fs::read_to_string(&path) {
            if let Ok(storage) = serde_json::from_str::<StorageV2>(&raw) {
                devices = storage.devices;
            } else if let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw) {
                // 兼容 v1：{"tokens": ["<hash>", ...]}
                if let Some(list) = value.get("tokens").and_then(|v| v.as_array()) {
                    for item in list {
                        if let Some(hash) = item.as_str() {
                            devices.push(DeviceToken {
                                hash: hash.to_string(),
                                name: "(legacy)".into(),
                                created_at_ms: 0,
                            });
                        }
                    }
                }
            }
        }
        Ok(Self {
            path,
            devices: Mutex::new(devices),
            pairing: Mutex::new(None),
        })
    }

    /// 校验 token。
    pub fn verify(&self, token: &str) -> bool {
        let digest = hash(token);
        self.devices
            .lock()
            .map(|devices| devices.iter().any(|d| d.hash == digest))
            .unwrap_or(false)
    }

    /// 注册一个已有 token（`--token` 引导用），返回是否新增。
    pub fn add(&self, token: &str) -> Result<bool, AuthError> {
        self.add_named(token, "bootstrap")
    }

    fn add_named(&self, token: &str, name: &str) -> Result<bool, AuthError> {
        let digest = hash(token);
        let mut devices = self.devices.lock().map_err(|_| AuthError::Rng)?;
        if devices.iter().any(|d| d.hash == digest) {
            return Ok(false);
        }
        devices.push(DeviceToken {
            hash: digest,
            name: name.to_string(),
            created_at_ms: now_ms(),
        });
        persist(&self.path, &devices)?;
        Ok(true)
    }

    /// 生成一次性配对码（10 分钟有效），返回明文码。
    pub fn new_pairing_code(&self) -> Result<String, AuthError> {
        let code = random_digits(6)?;
        let mut slot = self.pairing.lock().map_err(|_| AuthError::Rng)?;
        *slot = Some(Pairing {
            code: code.clone(),
            expires: Instant::now() + Duration::from_secs(600),
        });
        Ok(code)
    }

    /// 用配对码换设备 token（同时登记设备名）。
    pub fn pair(&self, code: &str, name: &str) -> Result<String, AuthError> {
        {
            let mut slot = self.pairing.lock().map_err(|_| AuthError::Rng)?;
            match slot.as_ref() {
                Some(pairing) if pairing.code == code && Instant::now() < pairing.expires => {}
                _ => return Err(AuthError::InvalidCode),
            }
            // 一次性：用过即失效
            *slot = None;
        }
        let token = random_hex(32)?;
        let digest = hash(&token);
        let mut devices = self.devices.lock().map_err(|_| AuthError::Rng)?;
        devices.push(DeviceToken {
            hash: digest,
            name: if name.trim().is_empty() {
                "device".to_string()
            } else {
                name.to_string()
            },
            created_at_ms: now_ms(),
        });
        persist(&self.path, &devices)?;
        Ok(token)
    }

    /// 设备列表。
    pub fn devices(&self) -> Vec<DeviceInfo> {
        self.devices
            .lock()
            .map(|devices| {
                devices
                    .iter()
                    .map(|d| DeviceInfo {
                        id: d.hash[..d.hash.len().min(12)].to_string(),
                        name: d.name.clone(),
                        created_at_ms: d.created_at_ms,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// 按 id 前缀吊销设备，返回吊销后的设备数。
    pub fn revoke(&self, id_prefix: &str) -> Result<usize, AuthError> {
        if id_prefix.len() < 6 {
            return Err(AuthError::Ambiguous(id_prefix.to_string()));
        }
        let mut devices = self.devices.lock().map_err(|_| AuthError::Rng)?;
        let matches: Vec<usize> = devices
            .iter()
            .enumerate()
            .filter(|(_, d)| d.hash.starts_with(id_prefix))
            .map(|(index, _)| index)
            .collect();
        match matches.as_slice() {
            [] => Err(AuthError::NotFound(id_prefix.to_string())),
            [index] => {
                devices.remove(*index);
                persist(&self.path, &devices)?;
                Ok(devices.len())
            }
            _ => Err(AuthError::Ambiguous(id_prefix.to_string())),
        }
    }

    /// 已注册设备数（测试/日志用）。
    pub fn device_count(&self) -> usize {
        self.devices.lock().map(|d| d.len()).unwrap_or(0)
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn hash(token: &str) -> String {
    let digest = Sha256::digest(token.as_bytes());
    to_hex(&digest)
}

fn random_hex(bytes: usize) -> Result<String, AuthError> {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).map_err(|_| AuthError::Rng)?;
    Ok(to_hex(&buf))
}

fn random_digits(n: usize) -> Result<String, AuthError> {
    // 不能直接 `b % 10`：256 不是 10 的倍数，0–5 的出现概率会是 26/256、
    // 6–9 只有 25/256 —— 配对码的取值空间被系统性削弱约 4%。
    // 这里用拒绝采样：只接受 < 250 的字节（250 = 10 × 25），余数才均匀。
    let mut out = String::with_capacity(n);
    let mut buf = vec![0u8; n];
    while out.len() < n {
        getrandom::fill(&mut buf).map_err(|_| AuthError::Rng)?;
        for &b in &buf {
            if b < 250 && out.len() < n {
                out.push(char::from(b'0' + (b % 10)));
            }
        }
    }
    Ok(out)
}

fn to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn persist(path: &Path, devices: &[DeviceToken]) -> Result<(), AuthError> {
    let body = serde_json::to_string(&StorageV2 {
        version: 2,
        devices: devices.to_vec(),
    })
    .map_err(|e| AuthError::Io(std::io::Error::other(e)))?;
    let tmp = path.with_extension("json.tmp");
    {
        #[cfg(unix)]
        let mut file = {
            use std::os::unix::fs::OpenOptionsExt;
            std::fs::OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .mode(0o600)
                .open(&tmp)?
        };
        #[cfg(not(unix))]
        let mut file = std::fs::File::create(&tmp)?;
        use std::io::Write;
        file.write_all(body.as_bytes())?;
        file.flush()?;
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_dir(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "chorus-auth-{}-{}-{tag}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    #[test]
    fn add_verify_and_persist() {
        let dir = tmp_dir("persist");
        {
            let auth = Auth::open(&dir).expect("open");
            assert!(auth.add("dev-token").expect("add"));
            assert!(auth.verify("dev-token"));
            assert!(!auth.verify("wrong"));
        }
        let auth = Auth::open(&dir).expect("reopen");
        assert!(auth.verify("dev-token"));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn pairing_code_is_one_shot_and_named() {
        let dir = tmp_dir("pair");
        let auth = Auth::open(&dir).expect("open");
        let code = auth.new_pairing_code().expect("code");
        assert_eq!(code.len(), 6);
        let token = auth.pair(&code, "my-phone").expect("pair");
        assert!(auth.verify(&token));
        assert!(matches!(
            auth.pair(&code, "again"),
            Err(AuthError::InvalidCode)
        ));
        assert!(matches!(
            auth.pair("000000", "x"),
            Err(AuthError::InvalidCode)
        ));
        let devices = auth.devices();
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].name, "my-phone");
        assert_eq!(devices[0].id.len(), 12);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn revoke_by_prefix_and_persist() {
        let dir = tmp_dir("revoke");
        let auth = Auth::open(&dir).expect("open");
        auth.add("bootstrap-token").expect("add");
        let code = auth.new_pairing_code().expect("code");
        let phone = auth.pair(&code, "phone").expect("pair");
        assert_eq!(auth.device_count(), 2);
        let phone_id = auth
            .devices()
            .into_iter()
            .find(|d| d.name == "phone")
            .expect("phone")
            .id;
        assert_eq!(auth.revoke(&phone_id).expect("revoke"), 1);
        assert!(!auth.verify(&phone));
        assert!(auth.verify("bootstrap-token"));
        assert!(matches!(
            auth.revoke(&phone_id),
            Err(AuthError::NotFound(_))
        ));
        assert!(matches!(auth.revoke("abc"), Err(AuthError::Ambiguous(_))));
        drop(auth);
        let auth = Auth::open(&dir).expect("reopen");
        assert!(!auth.verify(&phone));
        assert!(auth.verify("bootstrap-token"));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn legacy_v1_storage_loads() {
        let dir = tmp_dir("legacy");
        std::fs::create_dir_all(&dir).expect("dir");
        let raw = format!(r#"{{"version":1,"tokens":["{}"]}}"#, hash("old-token"));
        std::fs::write(dir.join("tokens.json"), raw).expect("write");
        let auth = Auth::open(&dir).expect("open");
        assert!(auth.verify("old-token"));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn tokens_are_not_stored_in_plaintext() {
        let dir = tmp_dir("hashed");
        let auth = Auth::open(&dir).expect("open");
        auth.add("super-secret-token").expect("add");
        let raw = std::fs::read_to_string(dir.join("tokens.json")).expect("read");
        assert!(!raw.contains("super-secret-token"), "不应存明文: {raw}");
        std::fs::remove_dir_all(dir).ok();
    }
}

#[cfg(test)]
mod pairing_code_tests {
    use super::random_digits;

    /// 配对码的每一位必须是**均匀**的。
    /// 原实现用 `b % 10`（256 不是 10 的倍数）导致 0–5 比 6–9 更容易出现，
    /// 取值空间被系统性削弱。这里用大样本卡方粗检。
    #[test]
    fn random_digits_is_uniform() {
        let samples = 60_000usize;
        let mut counts = [0usize; 10];
        for _ in 0..samples {
            let code = random_digits(1).expect("生成失败");
            let d = code.as_bytes()[0] - b'0';
            counts[d as usize] += 1;
        }
        // 每位的期望次数是 6000；允许 ±15% 的抽样波动。
        let expected = samples / 10;
        for (d, &c) in counts.iter().enumerate() {
            let dev = (c as f64 - expected as f64).abs() / expected as f64;
            assert!(
                dev < 0.15,
                "数字 {d} 出现 {c} 次，偏离期望 {expected} 达 {:.1}%（均匀生成不应超过 15%）",
                dev * 100.0
            );
        }
    }

    /// 长度与字符集必须正确：只含 0–9，长度为请求值。
    #[test]
    fn random_digits_shape() {
        let code = random_digits(6).expect("生成失败");
        assert_eq!(code.len(), 6);
        assert!(
            code.chars().all(|c| c.is_ascii_digit()),
            "应只含数字: {code}"
        );
    }
}
