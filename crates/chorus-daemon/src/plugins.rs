//! daemon 侧插件装配：从 `<data>/plugins/<id>/` 加载清单与 WASM，暴露列表与执行。
//!
//! 目录约定：`plugins/<dir>/manifest.json` +（wasm 类型）`plugin.wasm`。
//! 加载失败不致命：记录错误并在 `plugins` 列表里显示，daemon 继续服务。

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use chorus_plugin_host::signature::verify_wasm;
use chorus_plugin_host::{Manifest, PluginError, PluginKind, WasmLimits, WasmPlugin};
use ed25519_dalek::VerifyingKey;
use serde_json::{Value, json};

struct PluginEntry {
    dir_name: String,
    manifest: Option<Manifest>,
    error: Option<String>,
    /// wasm 插件实例（需要 &mut 执行，放在 Mutex 里）。
    wasm: Option<Mutex<WasmPlugin>>,
}

/// 插件集合（含加载审计）。
pub struct PluginManager {
    entries: Vec<PluginEntry>,
    audit: Vec<Value>,
    /// 审计文件路径（读取以此为准，见 `audit` 方法注释）。
    audit_path: Option<PathBuf>,
    /// 配置的插件签名信任根数量。
    trust_roots: usize,
}

impl PluginManager {
    /// 扫描目录并尽力加载每个插件；`public_keys` 非空时强制校验签名（任一信任根通过即可）。
    ///
    /// 加载结果写入 `<data>/audit.log`（JSONL，超限自动轮转），并保留在内存供 `audit` 命令查询。
    pub fn load(dir: &Path, public_keys: &[VerifyingKey]) -> Self {
        let audit_path = dir.parent().map(|parent| parent.join("audit.log"));
        Self::load_inner(dir, public_keys, audit_path)
    }

    fn load_inner(dir: &Path, public_keys: &[VerifyingKey], audit_path: Option<PathBuf>) -> Self {
        let trust_roots = public_keys.len();
        let mut entries = Vec::new();
        let Ok(read_dir) = std::fs::read_dir(dir) else {
            return Self {
                entries,
                audit: Vec::new(),
                audit_path: audit_path.clone(),
                trust_roots,
            };
        };
        for entry in read_dir.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let dir_name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            entries.push(Self::load_one(&path, dir_name, public_keys));
        }
        entries.sort_by(|a, b| a.dir_name.cmp(&b.dir_name));

        let audit: Vec<Value> = entries
            .iter()
            .map(|entry| {
                let manifest = entry.manifest.as_ref();
                json!({
                    "ts_ms": now_ms(),
                    "dir": entry.dir_name,
                    "id": manifest.map(|m| m.id.clone()),
                    "kind": manifest.map(|m| match m.kind {
                        PluginKind::Native => "native",
                        PluginKind::Wasm => "wasm",
                    }),
                    "status": if entry.error.is_some() { "error" } else { "ready" },
                    "error": entry.error.clone(),
                    "signature_verified": !public_keys.is_empty(),
                })
            })
            .collect();
        if let Some(path) = &audit_path {
            append_audit(path, &audit);
        }
        Self {
            entries,
            audit,
            audit_path,
            trust_roots,
        }
    }

    /// 配置的插件签名信任根数量。
    pub fn trust_roots(&self) -> usize {
        self.trust_roots
    }

    /// 审计条目（最近 `limit` 条）。
    ///
    /// 以**磁盘上的 `audit.log` 为准**：内存版本只在启动时装载一次，
    /// 之后的策略/凭据等操作只会追加到文件（实测过：内存读取导致审计永远是空的）。
    pub fn audit(&self, limit: usize) -> Vec<Value> {
        if let Some(path) = &self.audit_path
            && let Ok(raw) = std::fs::read_to_string(path)
        {
            let mut rows: Vec<Value> = raw
                .lines()
                .filter(|line| !line.trim().is_empty())
                .filter_map(|line| serde_json::from_str(line).ok())
                .collect();
            // 新的在后：取最后 limit 条。
            // 注意不要用 split_off 的返回值当结果 —— 它返回的是被切下来的**尾部**，
            // 但只有 start < len 时才有内容；空文件/单条记录时容易误判（实测踩到）。
            if rows.len() <= limit {
                return rows;
            }
            return rows.split_off(rows.len() - limit);
        }
        let start = self.audit.len().saturating_sub(limit);
        self.audit[start..].to_vec()
    }

    fn load_one(path: &Path, dir_name: String, public_keys: &[VerifyingKey]) -> PluginEntry {
        let manifest_path = path.join("manifest.json");
        let Ok(raw) = std::fs::read_to_string(&manifest_path) else {
            return PluginEntry {
                dir_name,
                manifest: None,
                error: Some("缺少 manifest.json".into()),
                wasm: None,
            };
        };
        let manifest = match Manifest::parse(&raw) {
            Ok(m) => m,
            Err(err) => {
                return PluginEntry {
                    dir_name,
                    manifest: None,
                    error: Some(err.to_string()),
                    wasm: None,
                };
            }
        };
        if manifest.kind == PluginKind::Native {
            return PluginEntry {
                dir_name,
                manifest: Some(manifest),
                error: Some("native 插件需编译进宿主，不能从目录加载".into()),
                wasm: None,
            };
        }
        let wasm_path = path.join("plugin.wasm");
        let wasm_bytes = match std::fs::read(&wasm_path) {
            Ok(bytes) => bytes,
            Err(err) => {
                return PluginEntry {
                    dir_name,
                    manifest: Some(manifest),
                    error: Some(format!("读取 plugin.wasm 失败: {err}")),
                    wasm: None,
                };
            }
        };
        if !public_keys.is_empty() {
            let result: Result<(), String> = match manifest.signature.as_deref() {
                Some(signature) => {
                    let mut last_error = None;
                    let mut verified = false;
                    for key in public_keys {
                        match verify_wasm(key, signature, &wasm_bytes) {
                            Ok(()) => {
                                verified = true;
                                break;
                            }
                            Err(err) => last_error = Some(err.to_string()),
                        }
                    }
                    if verified {
                        Ok(())
                    } else {
                        Err(last_error.unwrap_or_else(|| "没有任何信任根能验证该签名".to_string()))
                    }
                }
                None => Err("已启用插件签名校验，但清单未提供 signature".to_string()),
            };
            if let Err(err) = result {
                return PluginEntry {
                    dir_name,
                    manifest: Some(manifest),
                    error: Some(err),
                    wasm: None,
                };
            }
        } else if manifest.signature.is_some() {
            // 未启用校验时签名仅作记录，不阻塞加载
        }
        match WasmPlugin::load(manifest.clone(), wasm_bytes, WasmLimits::default()) {
            Ok(plugin) => PluginEntry {
                dir_name,
                manifest: Some(manifest),
                wasm: Some(Mutex::new(plugin)),
                error: None,
            },
            Err(err) => PluginEntry {
                dir_name,
                manifest: Some(manifest),
                error: Some(err.to_string()),
                wasm: None,
            },
        }
    }

    /// 列表（供 `plugins` 命令）。
    pub fn list(&self) -> Vec<Value> {
        self.entries
            .iter()
            .map(|entry| {
                let manifest = entry.manifest.as_ref();
                json!({
                    "dir": entry.dir_name,
                    "id": manifest.map(|m| m.id.clone()),
                    "name": manifest.map(|m| m.name.clone()),
                    "version": manifest.map(|m| m.version.clone()),
                    "kind": manifest.map(|m| match m.kind {
                        PluginKind::Native => "native",
                        PluginKind::Wasm => "wasm",
                    }),
                    "capabilities": manifest.map(|m| m.capabilities.iter().map(|c| c.kind().to_string()).collect::<Vec<_>>()),
                    "status": if entry.error.is_some() { "error" } else { "ready" },
                    "error": entry.error.clone(),
                })
            })
            .collect()
    }

    /// 执行 wasm 插件的 `run()`。
    pub fn run(&self, id: &str) -> Result<i32, String> {
        let Some(entry) = self
            .entries
            .iter()
            .find(|e| e.manifest.as_ref().is_some_and(|m| m.id == id))
        else {
            return Err(format!("plugin not found: {id}"));
        };
        if let Some(error) = &entry.error {
            return Err(error.clone());
        }
        let Some(wasm) = &entry.wasm else {
            return Err(format!("plugin {id} 不可执行"));
        };
        let mut plugin = wasm
            .lock()
            .map_err(|_| "plugin lock poisoned".to_string())?;
        plugin.run().map_err(describe_plugin_error)
    }

    /// 已就绪插件数。
    pub fn ready_count(&self) -> usize {
        self.entries.iter().filter(|e| e.error.is_none()).count()
    }
}

fn describe_plugin_error(err: PluginError) -> String {
    match err {
        PluginError::Denied(msg) => format!("capability denied: {msg}"),
        other => other.to_string(),
    }
}

/// 追加审计行；超过阈值（默认 1 MiB，可用 CHORUS_AUDIT_MAX_BYTES 覆盖）时轮转为 `audit.log.1`。
/// 追加审计记录到 JSONL（超限轮转）。供插件加载之外的敏感操作复用。
pub fn append_audit(path: &Path, records: &[Value]) {
    use std::io::Write;
    let max_bytes = chorus_core::audit::max_bytes();
    if let Ok(meta) = std::fs::metadata(path)
        && meta.len() >= max_bytes
    {
        let rotated = path.with_extension("log.1");
        let _ = std::fs::remove_file(&rotated);
        let _ = std::fs::rename(path, &rotated);
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        for record in records {
            let _ = writeln!(file, "{record}");
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
