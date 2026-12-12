//! uniffi 导出给 iOS/Android 薄壳的内核 API。
//!
//! 定位（ADR-0002 / ADR-0010）：移动端只做 UI、推送与审批，**不含业务逻辑**；
//! 所有状态来自 daemon。因此这里只暴露「连 daemon + 读状态 + 提交审批」的最小面：
//!
//! - [`connect`]：建立连接（Unix socket 或 TCP + token），返回可复用的 [`ChorusHandle`]
//! - [`ChorusHandle::sessions`]：会话列表（含成果数 / 待审批）
//! - [`ChorusHandle::session_output`]：某会话最近输出（用于移动端滚动阅读）
//! - [`ChorusHandle::approve`] / [`ChorusHandle::deny`]：审批结论
//! - [`proto_major`]：协议主版本，供壳做握手校验
//!
//! **同步阻塞 API**：uniffi 在调用侧线程上执行，网络 I/O 会阻塞该线程。
//!
//! 壳必须把调用放到后台线程/协程：
//! - Swift：`Task.detached { ... }` 后回 `MainActor` 更新 UI
//! - Kotlin：`withContext(Dispatchers.IO)`
//!
//! 这一点是**实测踩过的坑**：最初的 iOS 壳在 `MainActor` 上直接 `connect()`，
//! 连接期间主线程被阻塞，界面白屏不绘制。

uniffi::setup_scaffolding!();

use std::sync::Mutex;

use chorus_client::DaemonClient;
use chorus_proto::PROTO_MAJOR;

/// 连接目标：移动端几乎总是「远程 Host」，但保留本地 socket 便于模拟器调试。
#[derive(Debug, Clone, uniffi::Enum)]
pub enum ChorusTarget {
    /// 本地 Unix socket（模拟器 / 同机调试）。
    Socket { path: String },
    /// 远程 daemon：addr 形如 `host:port`，需要配对 token。
    Tcp { addr: String, token: String },
}

/// 会话摘要（跨语言 Record）。
#[derive(Debug, Clone, uniffi::Record)]
pub struct SessionSummary {
    /// 会话 id。
    pub id: String,
    /// agent 适配器标识。
    pub agent: String,
    /// 工作区。
    pub workspace: String,
    /// 运行状态：`running` / `interrupted` / `exit=N`。
    pub state: String,
    /// 成果数。
    pub results_count: u32,
    /// 是否有待审批。
    pub approval_pending: bool,
}

/// 内核错误的跨语言形式。
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum ChorusError {
    /// 连接失败。
    #[error("连接失败: {message}")]
    Connect {
        /// 细节。
        message: String,
    },
    /// 调用失败。
    #[error("调用失败: {message}")]
    Call {
        /// 细节。
        message: String,
    },
}

/// 已连接的内核句柄（薄壳持有一个，跨调用复用连接）。
#[derive(uniffi::Object)]
pub struct ChorusHandle {
    client: Mutex<DaemonClient>,
}

fn map_call(err: std::io::Error) -> ChorusError {
    ChorusError::Call {
        message: err.to_string(),
    }
}

#[uniffi::export]
/// 协议主版本，供客户端做握手校验。
pub fn proto_major() -> u16 {
    PROTO_MAJOR
}

#[uniffi::export]
/// 连接 daemon；成功后返回可复用句柄。
pub fn connect(target: ChorusTarget) -> Result<std::sync::Arc<ChorusHandle>, ChorusError> {
    let result = match target {
        ChorusTarget::Socket { path } => {
            #[cfg(unix)]
            {
                DaemonClient::connect_unix(&path)
            }
            #[cfg(not(unix))]
            {
                let _ = path;
                Err(std::io::Error::other(
                    "非 Unix 平台请使用 Tcp 目标（移动端应为 TCP + token）",
                ))
            }
        }
        ChorusTarget::Tcp { addr, token } => {
            DaemonClient::connect_tcp(addr).and_then(|mut client| {
                client.authenticate(&token)?;
                Ok(client)
            })
        }
    };
    let client = result.map_err(|err| ChorusError::Connect {
        message: err.to_string(),
    })?;
    Ok(std::sync::Arc::new(ChorusHandle {
        client: Mutex::new(client),
    }))
}

#[uniffi::export]
impl ChorusHandle {
    /// 会话列表（含成果数与待审批）。
    pub fn sessions(&self) -> Result<Vec<SessionSummary>, ChorusError> {
        let mut client = self.client.lock().map_err(|_| ChorusError::Call {
            message: "句柄已失效".into(),
        })?;
        let rows = client.list_health().map_err(map_call)?;
        Ok(rows
            .iter()
            .map(|row| {
                let exit = row["exit_code"].as_i64();
                let state = match exit {
                    Some(code) => format!("exit={code}"),
                    None if row["interrupted"].as_bool() == Some(true) => "interrupted".to_string(),
                    None => "running".to_string(),
                };
                SessionSummary {
                    id: row["id"].as_str().unwrap_or_default().to_string(),
                    agent: row["agent"].as_str().unwrap_or_default().to_string(),
                    workspace: row["workspace"].as_str().unwrap_or_default().to_string(),
                    state,
                    results_count: row["results_count"].as_u64().unwrap_or(0) as u32,
                    approval_pending: row["approval_pending"].as_bool().unwrap_or(false),
                }
            })
            .collect())
    }

    /// 某会话最近输出（移动端滚动阅读用，默认 32 KiB）。
    pub fn session_output(&self, session: String, tail_bytes: u32) -> Result<String, ChorusError> {
        let mut client = self.client.lock().map_err(|_| ChorusError::Call {
            message: "句柄已失效".into(),
        })?;
        let bytes = if tail_bytes == 0 {
            32768
        } else {
            tail_bytes as usize
        };
        let snapshot = client.snapshot(&session, bytes).map_err(map_call)?;
        Ok(snapshot["tail"].as_str().unwrap_or_default().to_string())
    }

    /// 批准待审批。
    pub fn approve(&self, session: String) -> Result<(), ChorusError> {
        let mut client = self.client.lock().map_err(|_| ChorusError::Call {
            message: "句柄已失效".into(),
        })?;
        client
            .emit_approval_resolved(&session, true)
            .map(|_| ())
            .map_err(map_call)
    }

    /// 拒绝待审批。
    pub fn deny(&self, session: String) -> Result<(), ChorusError> {
        let mut client = self.client.lock().map_err(|_| ChorusError::Call {
            message: "句柄已失效".into(),
        })?;
        client
            .emit_approval_resolved(&session, false)
            .map(|_| ())
            .map_err(map_call)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proto_major_matches_shared_constant() {
        assert_eq!(proto_major(), PROTO_MAJOR);
    }

    #[test]
    fn connect_to_missing_socket_reports_error() {
        let err = connect(ChorusTarget::Socket {
            path: "/tmp/chorus-definitely-missing.sock".into(),
        });
        assert!(err.is_err(), "不存在的 socket 应报错");
    }
}
