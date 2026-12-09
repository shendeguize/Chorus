//! TCP 控制面的鉴权：配对码换设备 token，token 以 SHA-256 摘要落盘。
//!
//! 设计（ADR-0015 的 MVP 切面）：
//! - Unix socket 依赖文件权限，视为本地可信，不强制 token；
//! - TCP 必须 `hello`（已有 token）或 `pair`（一次性配对码换 token）；
//! - 设备 token 只存摘要，服务端不保存明文；配对码 10 分钟过期、一次性。

use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

/// 鉴权错误。
#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    /// 配对码无效或已过期。
    #[error("invalid or expired pairing code")]
    InvalidCode,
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

/// 设备 token 注册表 + 一次性配对码。
pub struct Auth {
    path: PathBuf,
    tokens: Mutex<HashSet<String>>,
    pairing: Mutex<Option<Pairing>>,
}

impl Auth {
    /// 打开（或创建）数据目录下的 token 存储。
    pub fn open(data_dir: &Path) -> Result<Self, AuthError> {
        std::fs::create_dir_all(data_dir)?;
        let path = data_dir.join("tokens.json");
        let mut tokens = HashSet::new();
        if let Ok(raw) = std::fs::read_to_string(&path) {
            if let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw) {
                if let Some(list) = value.get("tokens").and_then(|v| v.as_array()) {
                    for item in list {
                        if let Some(token) = item.as_str() {
                            tokens.insert(token.to_string());
                        }
                    }
                }
            }
        }
        Ok(Self {
            path,
            tokens: Mutex::new(tokens),
            pairing: Mutex::new(None),
        })
    }

    /// 校验 token。
    pub fn verify(&self, token: &str) -> bool {
        let digest = hash(token);
        self.tokens
            .lock()
            .map(|set| set.contains(&digest))
            .unwrap_or(false)
    }

    /// 注册一个已有 token（`--token` 引导用），返回是否新增。
    pub fn add(&self, token: &str) -> Result<bool, AuthError> {
        let digest = hash(token);
        let mut set = self.tokens.lock().map_err(|_| AuthError::Rng)?;
        if !set.insert(digest) {
            return Ok(false);
        }
        persist(&self.path, &set)?;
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

    /// 用配对码换设备 token。
    pub fn pair(&self, code: &str) -> Result<String, AuthError> {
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
        let mut set = self.tokens.lock().map_err(|_| AuthError::Rng)?;
        set.insert(digest);
        persist(&self.path, &set)?;
        Ok(token)
    }

    /// 已注册设备数（测试/日志用）。
    pub fn device_count(&self) -> usize {
        self.tokens.lock().map(|set| set.len()).unwrap_or(0)
    }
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
    let mut buf = vec![0u8; n];
    getrandom::fill(&mut buf).map_err(|_| AuthError::Rng)?;
    Ok(buf.iter().map(|b| char::from(b'0' + (b % 10))).collect())
}

fn to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn persist(path: &Path, tokens: &HashSet<String>) -> Result<(), AuthError> {
    let mut list: Vec<&String> = tokens.iter().collect();
    list.sort();
    let body = serde_json::json!({"version": 1, "tokens": list});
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
        file.write_all(body.to_string().as_bytes())?;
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
        // 重开：验证持久化
        let auth = Auth::open(&dir).expect("reopen");
        assert!(auth.verify("dev-token"));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn pairing_code_is_one_shot() {
        let dir = tmp_dir("pair");
        let auth = Auth::open(&dir).expect("open");
        let code = auth.new_pairing_code().expect("code");
        assert_eq!(code.len(), 6);
        let token = auth.pair(&code).expect("pair");
        assert!(auth.verify(&token));
        assert!(matches!(auth.pair(&code), Err(AuthError::InvalidCode)));
        assert!(matches!(auth.pair("000000"), Err(AuthError::InvalidCode)));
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
