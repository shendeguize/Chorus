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
}

impl PluginManager {
    /// 扫描目录并尽力加载每个插件；`public_key` 非空时强制校验签名。
    ///
    /// 加载结果写入 `<data>/audit.log`（JSONL），并保留在内存供 `audit` 命令查询。
    pub fn load(dir: &Path, public_key: Option<&VerifyingKey>) -> Self {
        let audit_path = dir.parent().map(|parent| parent.join("audit.log"));
        Self::load_inner(dir, public_key, audit_path)
    }

    fn load_inner(
        dir: &Path,
        public_key: Option<&VerifyingKey>,
        audit_path: Option<PathBuf>,
    ) -> Self {
        let mut entries = Vec::new();
        let Ok(read_dir) = std::fs::read_dir(dir) else {
            return Self {
                entries,
                audit: Vec::new(),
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
            entries.push(Self::load_one(&path, dir_name, public_key));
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
                    "signature_verified": public_key.is_some(),
                })
            })
            .collect();
        if let Some(path) = &audit_path {
            use std::io::Write;
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
            {
                for record in &audit {
                    let _ = writeln!(file, "{record}");
                }
            }
        }
        Self { entries, audit }
    }

    /// 审计条目（最近 `limit` 条，内存版本）。
    pub fn audit(&self, limit: usize) -> Vec<Value> {
        let start = self.audit.len().saturating_sub(limit);
        self.audit[start..].to_vec()
    }

    fn load_one(path: &Path, dir_name: String, public_key: Option<&VerifyingKey>) -> PluginEntry {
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
        if let Some(public_key) = public_key {
            let result: Result<(), String> = match manifest.signature.as_deref() {
                Some(signature) => {
                    verify_wasm(public_key, signature, &wasm_bytes).map_err(|e| e.to_string())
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

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
