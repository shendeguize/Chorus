//! daemon 侧凭据服务：保险库 + 本机设备身份（E2EE 同步的宿主侧）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chorus_secrets::{DeviceIdentity, Entry, SecretsError, Vault};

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

/// 已配对设备记录。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Default)]
pub struct PeerRecord {
    /// 对端网络地址（`host:port`，可空）。
    #[serde(default)]
    pub addr: String,
    /// 对端 Ed25519 验签公钥（hex，可空表示旧记录）。
    #[serde(default)]
    pub sig_pubkey: String,
    /// 对端最近的密钥轮换 epoch（0 表示未知）。
    #[serde(default)]
    pub key_epoch: u64,
}

/// daemon 持有的凭据状态（跨连接共享）。
pub struct Secrets {
    vault: Mutex<Vault>,
    identity: DeviceIdentity,
    pairings: Mutex<HashMap<String, PendingPairing>>,
    dir: PathBuf,
    peers: Mutex<std::collections::BTreeMap<String, PeerRecord>>,
    /// 本机同步序号（单调递增，持久化）。
    sync_seq: Mutex<u64>,
    /// 已见过的各发送方最新序号（持久化，防重放/回滚）。
    sync_seen: Mutex<std::collections::BTreeMap<String, u64>>,
    /// 累计合并冲突数（同时间戳不同值）。
    conflicts: Mutex<u64>,
    /// 本地密钥轮换 epoch（每次 vault-rotate +1，随同步包广播）。
    key_epoch: Mutex<u64>,
    /// 请求尽快同步一次（轮换后触发）。
    sync_now: std::sync::atomic::AtomicBool,
}

impl Secrets {
    /// 在 `<data>/vault/` 下打开保险库与设备身份。
    pub fn open(data_dir: &Path) -> Result<Self, SecretsError> {
        let dir = data_dir.join("vault");
        let peers = std::fs::read_to_string(dir.join("peers.json"))
            .ok()
            .map(|raw| parse_peers(&raw))
            .unwrap_or_default();
        let sync_seq = std::fs::read_to_string(dir.join("sync_seq"))
            .ok()
            .and_then(|raw| raw.trim().parse::<u64>().ok())
            .unwrap_or(0);
        let key_epoch = std::fs::read_to_string(dir.join("key_epoch"))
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
            conflicts: Mutex::new(0),
            key_epoch: Mutex::new(key_epoch),
            sync_now: std::sync::atomic::AtomicBool::new(false),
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
            .set(name, value)?;
        self.append_vault_audit("set", name);
        Ok(())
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
        let sealed = chorus_secrets::seal_to(recipient, &payload)?;
        self.append_vault_audit(
            "export",
            &format!("to={}", &recipient[..recipient.len().min(12)]),
        );
        Ok(sealed)
    }

    /// 导入其它设备的密文，返回导入条数。
    pub fn import_sealed(&self, sealed: &str) -> Result<usize, SecretsError> {
        let plain = self.identity.open_sealed(sealed)?;
        let value: serde_json::Value = serde_json::from_slice(&plain)?;
        let (report, count) = self.merge_value(value)?;
        let _ = report;
        self.append_vault_audit("import", &format!("count={count}"));
        Ok(count)
    }

    /// 解析并合并 `entries`（优先新格式 records，回退旧 string map）。
    fn merge_value(
        &self,
        value: serde_json::Value,
    ) -> Result<(chorus_secrets::MergeReport, usize), SecretsError> {
        let entries_value = value.get("entries").cloned().unwrap_or(value);
        let (incoming, legacy): (std::collections::BTreeMap<String, Entry>, bool) =
            match serde_json::from_value::<std::collections::BTreeMap<String, Entry>>(
                entries_value.clone(),
            ) {
                Ok(map) => (map, false),
                Err(_) => (
                    serde_json::from_value::<std::collections::BTreeMap<String, String>>(
                        entries_value,
                    )?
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
                    true,
                ),
            };
        let count = incoming.len();
        let mut vault = self.vault.lock().map_err(|_| SecretsError::Rng)?;
        let report = if legacy {
            vault.merge_legacy(
                incoming
                    .into_iter()
                    .map(|(name, entry)| (name, entry.value))
                    .collect(),
            )?
        } else {
            vault.merge(incoming)?
        };
        drop(vault);
        if report.conflicts > 0
            && let Ok(mut conflicts) = self.conflicts.lock()
        {
            *conflicts += report.conflicts as u64;
        }
        Ok((report, count))
    }

    /// 累计合并冲突数。
    pub fn conflicts(&self) -> u64 {
        self.conflicts.lock().map(|c| *c).unwrap_or(0)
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
        let mut payload = serde_json::json!({
            "v": 1,
            "sender": self.device_public_key(),
            "sig_pubkey": self.identity.signing_key_hex(),
            "key_epoch": self.key_epoch(),
            "seq": seq,
            "ts_ms": std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0),
            "entries": entries,
        });
        // 签名覆盖除 sig 之外的全部字段（serde_json 对象键有序，重序列化稳定）
        let signature = self.identity.sign(&serde_json::to_vec(&payload)?);
        payload["sig"] = serde_json::json!(signature);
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
                .merge_legacy(entries)?;
            return Ok(count);
        }
        let sender = value
            .get("sender")
            .and_then(|v| v.as_str())
            .ok_or_else(|| SecretsError::BadPayload("同步包缺少 sender".into()))?
            .to_string();
        let signature = value
            .get("sig")
            .and_then(|v| v.as_str())
            .ok_or_else(|| SecretsError::BadPayload("同步包缺少签名".into()))?
            .to_string();
        let expected_sig_key = {
            let peers = self.peers.lock().map_err(|_| SecretsError::Rng)?;
            peers
                .get(&sender)
                .map(|record| record.sig_pubkey.clone())
                .ok_or_else(|| {
                    SecretsError::BadPayload(format!("未知发送方（未配对）: {sender}"))
                })?
        };
        if expected_sig_key.is_empty() {
            return Err(SecretsError::BadPayload(
                "对端缺少签名公钥，请重新配对".into(),
            ));
        }
        let mut unsigned = value.clone();
        if let Some(object) = unsigned.as_object_mut() {
            object.remove("sig");
        }
        chorus_secrets::verify_signature(
            &expected_sig_key,
            &signature,
            &serde_json::to_vec(&unsigned)?,
        )?;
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
        let (_, count) = self.merge_value(value.clone())?;
        if let Some(epoch) = value.get("key_epoch").and_then(serde_json::Value::as_u64) {
            if let Ok(mut peers) = self.peers.lock() {
                if let Some(record) = peers.get_mut(&sender) {
                    record.key_epoch = epoch;
                    if let Ok(raw) = serde_json::to_string_pretty(&*peers) {
                        let _ = std::fs::write(self.dir.join("peers.json"), raw);
                    }
                }
            }
        }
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
        self.append_vault_audit("pair-initiate", &peer[..peer.len().min(12)]);
        Ok(pending)
    }

    /// 确认配对：返回发给对端的密文（需用户核对短码后再调用）。
    pub fn pair_confirm(&self, id: &str) -> Result<String, SecretsError> {
        // 审计在成功返回前写入（见函数末尾）
        let mut pairings = self.pairings.lock().map_err(|_| SecretsError::Rng)?;
        let pending = pairings
            .get_mut(id)
            .ok_or_else(|| SecretsError::BadPayload(format!("pairing not found: {id}")))?;
        if pending.confirmed {
            if let Some(sealed) = &pending.sealed_for_peer {
                return Ok(sealed.clone());
            }
        }
        let entries = {
            let vault = self.vault.lock().map_err(|_| SecretsError::Rng)?;
            vault.entries().clone()
        };
        let payload = serde_json::json!({
            "v": 1,
            "sender": self.device_public_key(),
            "sig_pubkey": self.identity.signing_key_hex(),
            "entries": entries,
        });
        let plain = serde_json::to_vec(&payload)?;
        let sealed = chorus_secrets::seal_to(&pending.peer, &plain)?;
        pending.confirmed = true;
        pending.sealed_for_peer = Some(sealed.clone());
        let peer = pending.peer[..pending.peer.len().min(12)].to_string();
        drop(pairings);
        self.append_vault_audit("pair-confirm", &peer);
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
        // 配对包：{v,sender,sig_pubkey,entries}（兼容旧裸 entries map）
        let plain = self.identity.open_sealed(sealed_from_peer)?;
        let value: serde_json::Value = serde_json::from_slice(&plain)?;
        let sig_pubkey = value
            .get("sig_pubkey")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let imported = if value.get("entries").is_some() {
            let (_, count) = self.merge_value(value.clone())?;
            count
        } else {
            let legacy: std::collections::BTreeMap<String, String> =
                serde_json::from_slice(&plain)?;
            let count = legacy.len();
            self.vault
                .lock()
                .map_err(|_| SecretsError::Rng)?
                .merge_legacy(legacy)?;
            count
        };
        if let Some((peer, addr)) = peer {
            self.add_peer(&peer, addr.as_deref(), sig_pubkey.as_deref());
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
            .map(|peers| {
                peers
                    .iter()
                    .map(|(k, v)| (k.clone(), v.addr.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// 对端最近上报的密钥轮换 epoch。
    pub fn peer_epoch(&self, peer: &str) -> Option<u64> {
        self.peers
            .lock()
            .ok()
            .and_then(|peers| peers.get(peer).map(|record| record.key_epoch))
    }

    /// 记录已配对设备（持久化到 peers.json）。
    pub fn add_peer(&self, peer: &str, addr: Option<&str>, sig_pubkey: Option<&str>) {
        if let Ok(mut peers) = self.peers.lock() {
            let entry = peers.entry(peer.to_string()).or_default();
            if let Some(addr) = addr
                && !addr.is_empty()
            {
                entry.addr = addr.to_string();
            }
            if let Some(sig) = sig_pubkey
                && !sig.is_empty()
            {
                entry.sig_pubkey = sig.to_string();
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

    /// 轮换本地主密钥（返回新版本）；同时递增密钥 epoch 并触发一次即时同步。
    fn vault_audit_path(&self) -> std::path::PathBuf {
        self.dir.join("vault-audit.log")
    }

    /// 记录一条凭据操作审计（不含敏感值；超过 512 KiB 时只保留最近一半）。
    fn append_vault_audit(&self, action: &str, detail: &str) {
        use std::io::Write;
        let ts_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let line =
            serde_json::json!({"ts_ms": ts_ms, "action": action, "detail": detail}).to_string();
        let path = self.vault_audit_path();
        if let Ok(meta) = std::fs::metadata(&path)
            && meta.len() > 512 * 1024
            && let Ok(raw) = std::fs::read_to_string(&path)
        {
            let lines: Vec<&str> = raw.lines().collect();
            let keep = lines.len() / 2;
            let keep: Vec<&str> = lines[lines.len().saturating_sub(keep)..].to_vec();
            let _ = std::fs::write(&path, keep.join("\n") + "\n");
        }
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            let _ = writeln!(file, "{line}");
        }
    }

    /// 凭据操作审计历史。
    pub fn vault_audit_history(&self) -> Vec<serde_json::Value> {
        std::fs::read_to_string(self.vault_audit_path())
            .map(|raw| {
                raw.lines()
                    .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                    .collect()
            })
            .unwrap_or_default()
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

    pub fn rotate(&self) -> Result<u64, SecretsError> {
        let version = {
            let mut vault = self.vault.lock().map_err(|_| SecretsError::Rng)?;
            vault.rotate()?
        };
        if let Ok(mut epoch) = self.key_epoch.lock() {
            *epoch = epoch.saturating_add(1);
            let _ = std::fs::write(self.dir.join("key_epoch"), epoch.to_string());
        }
        self.sync_now
            .store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(version)
    }

    /// 当前密钥 epoch。
    pub fn key_epoch(&self) -> u64 {
        self.key_epoch.lock().map(|epoch| *epoch).unwrap_or(0)
    }

    /// 是否有待处理的即时同步请求。
    pub fn take_sync_request(&self) -> bool {
        self.sync_now
            .swap(false, std::sync::atomic::Ordering::SeqCst)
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

/// 解析 peers.json：兼容旧格式（值直接是地址字符串）与新格式（PeerRecord）。
fn parse_peers(raw: &str) -> std::collections::BTreeMap<String, PeerRecord> {
    use std::collections::BTreeMap;
    let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) else {
        return BTreeMap::new();
    };
    let Some(object) = value.as_object() else {
        return BTreeMap::new();
    };
    let mut peers = BTreeMap::new();
    for (key, value) in object {
        let record = if let Some(addr) = value.as_str() {
            PeerRecord {
                addr: addr.to_string(),
                sig_pubkey: String::new(),
                key_epoch: 0,
            }
        } else {
            serde_json::from_value::<PeerRecord>(value.clone()).unwrap_or_default()
        };
        peers.insert(key.clone(), record);
    }
    peers
}
