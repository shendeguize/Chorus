//! 插件清单：id/版本/类型/能力/贡献点。

use serde::{Deserialize, Serialize};

use crate::PluginError;

/// 插件类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PluginKind {
    /// 编译进发行版的官方插件（受信，全权限）。
    Native,
    /// 第三方插件，跑在 WASM 沙箱里，按清单授权。
    Wasm,
}

/// 能力声明。WASM 插件只能使用这里声明过、且宿主实现了的能力。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Capability {
    /// 只读文件（路径前缀白名单）。
    FsRead {
        /// 允许的路径前缀。
        paths: Vec<String>,
    },
    /// 写文件（路径前缀白名单）。
    FsWrite {
        /// 允许的路径前缀。
        paths: Vec<String>,
    },
    /// 网络访问（域名白名单）。
    Net {
        /// 允许的域名。
        hosts: Vec<String>,
    },
    /// 启动子进程（可执行白名单）。
    ProcSpawn {
        /// 允许的程序。
        programs: Vec<String>,
    },
    /// 贡献 UI 面板。
    UiPanel,
    /// 注册模型 provider。
    ModelProvider,
    /// 注册通知渠道。
    NotifyChannel,
    /// 观察会话事件流（只读）。
    SessionObserve,
}

impl Capability {
    /// 稳定标识（用于日志与错误信息）。
    pub fn kind(&self) -> &'static str {
        match self {
            Capability::FsRead { .. } => "fs-read",
            Capability::FsWrite { .. } => "fs-write",
            Capability::Net { .. } => "net",
            Capability::ProcSpawn { .. } => "proc-spawn",
            Capability::UiPanel => "ui-panel",
            Capability::ModelProvider => "model-provider",
            Capability::NotifyChannel => "notify-channel",
            Capability::SessionObserve => "session-observe",
        }
    }

    fn validate(&self) -> Result<(), PluginError> {
        let non_empty = |list: &[String], what: &str| -> Result<(), PluginError> {
            if list.is_empty() {
                return Err(PluginError::Manifest(format!(
                    "{what} 白名单不能为空（显式声明空列表等于要求全权限，已拒绝）"
                )));
            }
            Ok(())
        };
        match self {
            Capability::FsRead { paths } => non_empty(paths, "fs-read"),
            Capability::FsWrite { paths } => non_empty(paths, "fs-write"),
            Capability::Net { hosts } => non_empty(hosts, "net"),
            Capability::ProcSpawn { programs } => non_empty(programs, "proc-spawn"),
            _ => Ok(()),
        }
    }
}

/// 插件清单。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// 稳定 id（小写字母/数字/`.`/`-`）。
    pub id: String,
    /// 展示名。
    pub name: String,
    /// 版本（非空即可，M2 再校 semver）。
    pub version: String,
    /// 类型。
    pub kind: PluginKind,
    /// 能力清单。
    #[serde(default)]
    pub capabilities: Vec<Capability>,
    /// 贡献点（自由字段，宿主按需解释）。
    #[serde(default)]
    pub contributes: serde_json::Value,
    /// `plugin.wasm` 的 ed25519 签名（hex，可选；daemon 配了公钥时必须提供）。
    #[serde(default)]
    pub signature: Option<String>,
}

impl Manifest {
    /// 解析并校验清单。
    pub fn parse(json: &str) -> Result<Self, PluginError> {
        let manifest: Manifest =
            serde_json::from_str(json).map_err(|e| PluginError::Manifest(e.to_string()))?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// 校验字段。
    pub fn validate(&self) -> Result<(), PluginError> {
        let id_ok = !self.id.is_empty()
            && self.id.len() <= 64
            && self
                .id
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-');
        if !id_ok {
            return Err(PluginError::Manifest(format!("非法 id: {}", self.id)));
        }
        if self.name.trim().is_empty() {
            return Err(PluginError::Manifest("name 不能为空".into()));
        }
        if self.version.trim().is_empty() {
            return Err(PluginError::Manifest("version 不能为空".into()));
        }
        for capability in &self.capabilities {
            capability.validate()?;
        }
        Ok(())
    }

    /// 是否声明了某能力类型。
    pub fn has(&self, kind: &str) -> bool {
        self.capabilities.iter().any(|c| c.kind() == kind)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_manifest() {
        let json = r#"{
            "id": "acme.notify",
            "name": "Acme Notify",
            "version": "0.1.0",
            "kind": "wasm",
            "capabilities": [
                {"type": "notify-channel"},
                {"type": "net", "hosts": ["api.acme.dev"]}
            ]
        }"#;
        let manifest = Manifest::parse(json).expect("valid");
        assert_eq!(manifest.kind, PluginKind::Wasm);
        assert!(manifest.has("net"));
        assert!(manifest.has("notify-channel"));
        assert!(!manifest.has("proc-spawn"));
    }

    #[test]
    fn rejects_bad_id_and_empty_allowlists() {
        let bad_id = r#"{"id":"Acme Notify","name":"x","version":"1","kind":"wasm"}"#;
        assert!(Manifest::parse(bad_id).is_err());
        let empty_net = r#"{"id":"a.b","name":"x","version":"1","kind":"wasm",
            "capabilities":[{"type":"net","hosts":[]}]}"#;
        assert!(Manifest::parse(empty_net).is_err());
        let bad_version = r#"{"id":"a.b","name":"x","version":"","kind":"wasm"}"#;
        assert!(Manifest::parse(bad_version).is_err());
    }
}
