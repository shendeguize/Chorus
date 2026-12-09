//! daemon 侧凭据服务：保险库 + 本机设备身份（E2EE 同步的宿主侧）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chorus_secrets::{DeviceIdentity, SecretsError, Vault};

/// 待确认的配对会话（SAS 比对 + 凭据交换）。
#[derive(Clone)]
pub struct PendingPairing {
    /// 配对 id。
    pub id: String,
    /// 对端公钥（hex）。
    pub peer: String,
    /// 双方一致的 6 位短码。
    pub code: String,
    /// 用户是否已确认（带外比对过短码）。
    pub confirmed: bool,
    /// 确认后待发送给对端的密文。
    pub sealed_for_peer: Option<String>,
    /// 对端网络地址（`host:port`，用于自动网络同步）。
    pub addr: Option<String>,
}

/// daemon 持有的凭据状态（跨连接共享）。
pub struct Secrets {
    vault: Mutex<Vault>,
    identity: DeviceIdentity,
    pairings: Mutex<HashMap<String, PendingPairing>>,
    dir: PathBuf,
    peers: Mutex<std::collections::BTreeMap<String, String>>,
    /// 本机同步序号（单调递增，持久化）。
    sync_seq: Mutex<u64>,
    /// 已见过的各发送方最新序号（持久化，防重放/回滚）。
    sync_seen: Mutex<std::collections::BTreeMap<String, u64>>,
}

impl Secrets {
    /// 在 `<data>/vault/` 下打开保险库与设备身份。
    pub fn open(data_dir: &Path) -> Result<Self, SecretsError> {
        let dir = data_dir.join("vault");
        let peers = std::fs::read_to_string(dir.join("peers.json"))
            .ok()
            .and_then(|raw| {
                serde_json::from_str::<std::collections::BTreeMap<String, String>>(&raw).ok()
            })
            .unwrap_or_default();
        let sync_seq = std::fs::read_to_string(dir.join("sync_seq"))
            .ok()
            .and_then(|raw| raw.trim().parse::<u64>().ok())
            .unwrap_or(0);
        let sync_seen = std::fs::read_to_string(dir.join("sync_seen.json"))
            .ok()
            .and_then(|raw| {
                serde_json::from_str::<std::collections::BTreeMap<String, u64>>(&raw).ok()
            })
            .unwrap_or_default();
        Ok(Self {
            vault: Mutex::new(Vault::open(&dir)?),
            identity: DeviceIdentity::load_or_create(&dir)?,
            pairings: Mutex::new(HashMap::new()),
            dir,
            peers: Mutex::new(peers),
            sync_seq: Mutex::new(sync_seq),
            sync_seen: Mutex::new(sync_seen),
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

    /// 生成给对端的同步包：`{v,sender,seq,ts_ms,entries}` 密封后返回 hex。
    ///
    /// 每次调用都会让 `seq` 单调递增并持久化，用于接收端防重放。
    pub fn export_sync_bundle(&self, recipient: &str) -> Result<String, SecretsError> {
        let seq = {
            let mut seq = self.sync_seq.lock().map_err(|_| SecretsError::Rng)?;
            *seq = seq.saturating_add(1);
            (
                std::fs::write(self.dir.join("sync_seq"), seq.to_string()),
                *seq,
            )
                .1
        };
        let entries = {
            let vault = self.vault.lock().map_err(|_| SecretsError::Rng)?;
            vault.entries().clone()
        };
        let payload = serde_json::json!({
            "v": 1,
            "sender": self.device_public_key(),
            "seq": seq,
            "ts_ms": std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0),
            "entries": entries,
        });
        let plain = serde_json::to_vec(&payload)?;
        chorus_secrets::seal_to(recipient, &plain)
    }

    /// 处理收到的同步包：校验发送方与序号后合并；返回导入条数。
    ///
    /// 兼容旧格式（裸 entries map，无元数据）：直接合并，不做防重放。
    pub fn handle_incoming_sync(&self, sealed: &str) -> Result<usize, SecretsError> {
        let plain = self.identity.open_sealed(sealed)?;
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(&plain) else {
            return Err(SecretsError::BadPayload("同步包不是合法 JSON".into()));
        };
        if value.get("entries").is_none() {
            // 旧格式：裸 map
            let entries: std::collections::BTreeMap<String, String> =
                serde_json::from_slice(&plain)?;
            let count = entries.len();
            self.vault
                .lock()
                .map_err(|_| SecretsError::Rng)?
                .merge(entries)?;
            return Ok(count);
        }
        let sender = value
            .get("sender")
            .and_then(|v| v.as_str())
            .ok_or_else(|| SecretsError::BadPayload("同步包缺少 sender".into()))?
            .to_string();
        let seq = value
            .get("seq")
            .and_then(|v| v.as_u64())
            .ok_or_else(|| SecretsError::BadPayload("同步包缺少 seq".into()))?;
        if !self
            .peers
            .lock()
            .map_err(|_| SecretsError::Rng)?
            .contains_key(&sender)
        {
            return Err(SecretsError::BadPayload(format!(
                "未知发送方（未配对）: {sender}"
            )));
        }
        {
            let seen = self.sync_seen.lock().map_err(|_| SecretsError::Rng)?;
            if let Some(last) = seen.get(&sender)
                && seq <= *last
            {
                return Err(SecretsError::BadPayload(format!(
                    "重复或过期的同步包（seq={seq} <= {last}）"
                )));
            }
        }
        let entries: std::collections::BTreeMap<String, String> =
            serde_json::from_value(value.get("entries").cloned().unwrap_or_default())?;
        let count = entries.len();
        self.vault
            .lock()
            .map_err(|_| SecretsError::Rng)?
            .merge(entries)?;
        {
            let mut seen = self.sync_seen.lock().map_err(|_| SecretsError::Rng)?;
            seen.insert(sender, seq);
            if let Ok(raw) = serde_json::to_string_pretty(&*seen) {
                let _ = std::fs::write(self.dir.join("sync_seen.json"), raw);
            }
        }
        Ok(count)
    }

    /// 与对端公钥的配对短码。
    pub fn pairing_code(&self, peer: &str) -> Result<String, SecretsError> {
        chorus_secrets::pairing_code(&self.identity.public_key_hex(), peer)
    }

    /// 发起配对：生成配对 id 与短码（等待用户带外比对后确认）。
    pub fn pair_initiate(
        &self,
        peer: &str,
        addr: Option<&str>,
    ) -> Result<PendingPairing, SecretsError> {
        let code = self.pairing_code(peer)?;
        let id = random_id()?;
        let pending = PendingPairing {
            id: id.clone(),
            peer: peer.to_string(),
            code,
            confirmed: false,
            sealed_for_peer: None,
            addr: addr.map(str::to_string),
        };
        self.pairings
            .lock()
            .map_err(|_| SecretsError::Rng)?
            .insert(id, pending.clone());
        Ok(pending)
    }

    /// 确认配对：返回发给对端的密文（需用户核对短码后再调用）。
    pub fn pair_confirm(&self, id: &str) -> Result<String, SecretsError> {
        let mut pairings = self.pairings.lock().map_err(|_| SecretsError::Rng)?;
        let pending = pairings
            .get_mut(id)
            .ok_or_else(|| SecretsError::BadPayload(format!("pairing not found: {id}")))?;
        if pending.confirmed {
            if let Some(sealed) = &pending.sealed_for_peer {
                return Ok(sealed.clone());
            }
        }
        let sealed = self.export_to(&pending.peer)?;
        pending.confirmed = true;
        pending.sealed_for_peer = Some(sealed.clone());
        Ok(sealed)
    }

    /// 完成配对：导入对端确认后发来的密文。
    pub fn pair_complete(&self, id: &str, sealed_from_peer: &str) -> Result<usize, SecretsError> {
        {
            let pairings = self.pairings.lock().map_err(|_| SecretsError::Rng)?;
            let pending = pairings
                .get(id)
                .ok_or_else(|| SecretsError::BadPayload(format!("pairing not found: {id}")))?;
            if !pending.confirmed {
                return Err(SecretsError::BadPayload(format!(
                    "pairing 尚未确认（先核对短码）: {id}"
                )));
            }
        }
        let peer = {
            let pairings = self.pairings.lock().map_err(|_| SecretsError::Rng)?;
            pairings
                .get(id)
                .map(|pending| (pending.peer.clone(), pending.addr.clone()))
        };
        let imported = self.import_sealed(sealed_from_peer)?;
        if let Some((peer, addr)) = peer {
            self.add_peer(&peer, addr.as_deref());
        }
        self.pairings
            .lock()
            .map_err(|_| SecretsError::Rng)?
            .remove(id);
        Ok(imported)
    }

    /// 已配对设备公钥列表。
    pub fn peers(&self) -> Vec<String> {
        self.peers
            .lock()
            .map(|peers| peers.keys().cloned().collect())
            .unwrap_or_default()
    }

    /// 已配对设备 + 地址。
    pub fn peers_with_addr(&self) -> Vec<(String, String)> {
        self.peers
            .lock()
            .map(|peers| peers.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default()
    }

    /// 记录已配对设备（持久化到 peers.json；addr 可为空）。
    pub fn add_peer(&self, peer: &str, addr: Option<&str>) {
        if let Ok(mut peers) = self.peers.lock() {
            let entry = peers.entry(peer.to_string()).or_insert_with(String::new);
            if let Some(addr) = addr
                && !addr.is_empty()
            {
                *entry = addr.to_string();
            }
            if let Ok(raw) = serde_json::to_string_pretty(&*peers) {
                let _ = std::fs::write(self.dir.join("peers.json"), raw);
            }
        }
    }

    /// 向对端推送一次加密快照（HTTP POST /sync/<self-pubkey>）。
    pub fn push_sync(&self, peer: &str, addr: &str) -> Result<(), SecretsError> {
        let sealed = self.export_sync_bundle(peer)?;
        let self_key = self.device_public_key();
        let path = format!("/sync/{self_key}");
        let body = sealed.as_bytes();
        let request = format!(
            "POST {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        use std::io::{Read as _, Write as _};
        let mut stream = std::net::TcpStream::connect(addr)
            .map_err(|e| SecretsError::BadPayload(e.to_string()))?;
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(3)))
            .ok();
        stream
            .write_all(request.as_bytes())
            .and_then(|()| stream.write_all(body))
            .map_err(|e| SecretsError::BadPayload(e.to_string()))?;
        let mut response = String::new();
        let _ = stream.read_to_string(&mut response);
        if response.contains("\"ok\":true") {
            Ok(())
        } else {
            Err(SecretsError::BadPayload(format!(
                "对端未接受同步: {}",
                response.lines().next().unwrap_or("")
            )))
        }
    }

    /// 保险库版本与凭据数。
    pub fn status(&self) -> Result<(u64, usize), SecretsError> {
        let vault = self.vault.lock().map_err(|_| SecretsError::Rng)?;
        Ok((vault.version(), vault.len()))
    }

    /// 轮换本地主密钥（返回新版本）。
    pub fn rotate(&self) -> Result<u64, SecretsError> {
        let mut vault = self.vault.lock().map_err(|_| SecretsError::Rng)?;
        vault.rotate()
    }

    /// 一次共享目录同步：导出给每个 peer，并导入发给自己的密文文件。
    ///
    /// 文件约定：`<sync_dir>/<self>-to-<peer>.sealed`（hex 文本）。
    pub fn sync_once(&self, sync_dir: &Path) -> Result<usize, SecretsError> {
        std::fs::create_dir_all(sync_dir)?;
        let self_key = self.device_public_key();
        let peers = self.peers();

        for peer in &peers {
            let sealed = self.export_sync_bundle(peer)?;
            let path = sync_dir.join(format!("{self_key}-to-{peer}.sealed"));
            let tmp = path.with_extension("sealed.tmp");
            std::fs::write(&tmp, &sealed)?;
            std::fs::rename(&tmp, &path)?;
        }

        let mut imported = 0;
        let suffix = format!("-to-{self_key}.sealed");
        let Ok(read_dir) = std::fs::read_dir(sync_dir) else {
            return Ok(0);
        };
        for entry in read_dir.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.ends_with(&suffix) {
                continue;
            }
            let path = entry.path();
            if let Ok(sealed) = std::fs::read_to_string(&path) {
                if self.handle_incoming_sync(sealed.trim()).is_ok() {
                    imported += 1;
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
        Ok(imported)
    }

    /// 配对状态。
    pub fn pair_status(&self, id: &str) -> Result<Option<PendingPairing>, SecretsError> {
        Ok(self
            .pairings
            .lock()
            .map_err(|_| SecretsError::Rng)?
            .get(id)
            .map(|p| PendingPairing {
                id: p.id.clone(),
                peer: p.peer.clone(),
                code: p.code.clone(),
                confirmed: p.confirmed,
                sealed_for_peer: None,
                addr: p.addr.clone(),
            }))
    }
}

fn random_id() -> Result<String, SecretsError> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).map_err(|_| SecretsError::Rng)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}
