//! daemon 侧凭据服务：保险库 + 本机设备身份（E2EE 同步的宿主侧）。

use std::path::Path;
use std::sync::Mutex;

use chorus_secrets::{DeviceIdentity, SecretsError, Vault};

/// daemon 持有的凭据状态（跨连接共享）。
pub struct Secrets {
    vault: Mutex<Vault>,
    identity: DeviceIdentity,
}

impl Secrets {
    /// 在 `<data>/vault/` 下打开保险库与设备身份。
    pub fn open(data_dir: &Path) -> Result<Self, SecretsError> {
        let dir = data_dir.join("vault");
        Ok(Self {
            vault: Mutex::new(Vault::open(&dir)?),
            identity: DeviceIdentity::load_or_create(&dir)?,
        })
    }

    /// 本机设备公钥（hex）。
    pub fn device_public_key(&self) -> String {
        self.identity.public_key_hex()
    }

    /// 设置凭据。
    pub fn set(&self, name: &str, value: &str) -> Result<(), SecretsError> {
        self.vault
            .lock()
            .map_err(|_| SecretsError::Rng)?
            .set(name, value)
    }

    /// 读取凭据。
    pub fn get(&self, name: &str) -> Result<Option<String>, SecretsError> {
        let vault = self.vault.lock().map_err(|_| SecretsError::Rng)?;
        Ok(vault.get(name).map(str::to_string))
    }

    /// 列出凭据名。
    pub fn list(&self) -> Result<Vec<String>, SecretsError> {
        let vault = self.vault.lock().map_err(|_| SecretsError::Rng)?;
        Ok(vault.list().into_iter().map(str::to_string).collect())
    }

    /// 导出全部凭据给目标设备（密文 hex）。
    pub fn export_to(&self, recipient: &str) -> Result<String, SecretsError> {
        let vault = self.vault.lock().map_err(|_| SecretsError::Rng)?;
        let payload = serde_json::to_vec(vault.entries())?;
        chorus_secrets::seal_to(recipient, &payload)
    }

    /// 导入其它设备的密文，返回导入条数。
    pub fn import_sealed(&self, sealed: &str) -> Result<usize, SecretsError> {
        let plain = self.identity.open_sealed(sealed)?;
        let incoming: std::collections::BTreeMap<String, String> = serde_json::from_slice(&plain)?;
        let count = incoming.len();
        self.vault
            .lock()
            .map_err(|_| SecretsError::Rng)?
            .merge(incoming)?;
        Ok(count)
    }

    /// 与对端公钥的配对短码。
    pub fn pairing_code(&self, peer: &str) -> Result<String, SecretsError> {
        chorus_secrets::pairing_code(&self.identity.public_key_hex(), peer)
    }
}
