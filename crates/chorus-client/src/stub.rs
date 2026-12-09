//! 非 Unix 平台占位：Windows 传输层待实现（ADR-0021）。

use std::path::Path;
use std::sync::mpsc::Receiver;

use chorus_proto::EventRecord;
use serde_json::Value;

/// 会话摘要（占位类型）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRow {
    /// 会话 id。
    pub id: String,
    /// agent 标识。
    pub agent: String,
    /// 工作区。
    pub workspace: String,
    /// 进程 pid。
    pub pid: u32,
    /// 退出码。
    pub exit_code: Option<i32>,
}

/// 非 Unix 平台占位客户端。
pub struct DaemonClient;

impl DaemonClient {
    /// 当前平台未实现。
    pub fn connect(_path: impl AsRef<Path>) -> std::io::Result<Self> {
        Err(std::io::Error::other("chorus-client: windows 传输层未实现"))
    }

    /// 当前平台未实现。
    pub fn call(&mut self, _request: Value) -> std::io::Result<Value> {
        Err(std::io::Error::other("unsupported"))
    }

    /// 当前平台未实现。
    pub fn ping(&mut self) -> std::io::Result<()> {
        Err(std::io::Error::other("unsupported"))
    }

    /// 当前平台未实现。
    pub fn create(
        &mut self,
        _program: &str,
        _args: &[String],
        _agent: &str,
        _workspace: &str,
    ) -> std::io::Result<String> {
        Err(std::io::Error::other("unsupported"))
    }

    /// 当前平台未实现。
    pub fn list(&mut self) -> std::io::Result<Vec<SessionRow>> {
        Err(std::io::Error::other("unsupported"))
    }

    /// 当前平台未实现。
    pub fn subscribe(
        &mut self,
        _session: &str,
        _from: u64,
    ) -> std::io::Result<(Vec<EventRecord>, Receiver<EventRecord>)> {
        Err(std::io::Error::other("unsupported"))
    }

    /// 当前平台未实现。
    pub fn input(&mut self, _session: &str, _data: &str) -> std::io::Result<()> {
        Err(std::io::Error::other("unsupported"))
    }

    /// 当前平台未实现。
    pub fn resize(&mut self, _session: &str, _rows: u16, _cols: u16) -> std::io::Result<()> {
        Err(std::io::Error::other("unsupported"))
    }

    /// 当前平台未实现。
    pub fn kill(&mut self, _session: &str) -> std::io::Result<()> {
        Err(std::io::Error::other("unsupported"))
    }
}
