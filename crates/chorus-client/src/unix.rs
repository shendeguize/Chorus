//! Unix socket 实现。

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};

use chorus_proto::EventRecord;
use serde_json::{Value, json};

/// 会话摘要（与 daemon `list` 返回一致）。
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
    /// 退出码（未退出为 None）。
    pub exit_code: Option<i32>,
}

/// daemon 客户端：控制连接 + 按需打开的订阅连接。
pub struct DaemonClient {
    path: PathBuf,
    stream: UnixStream,
    reader: BufReader<UnixStream>,
}

impl DaemonClient {
    /// 连接到 daemon 的 Unix socket。
    pub fn connect(path: impl AsRef<Path>) -> std::io::Result<Self> {
        let path = path.as_ref().to_path_buf();
        let stream = UnixStream::connect(&path)?;
        let reader = BufReader::new(stream.try_clone()?);
        Ok(Self {
            path,
            stream,
            reader,
        })
    }

    /// 发送一条命令并读取一行 JSON 响应。
    pub fn call(&mut self, request: Value) -> std::io::Result<Value> {
        writeln!(self.stream, "{request}")?;
        self.stream.flush()?;
        let mut line = String::new();
        self.reader.read_line(&mut line)?;
        serde_json::from_str(&line)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    }

    /// 健康检查。
    pub fn ping(&mut self) -> std::io::Result<()> {
        let reply = self.call(json!({"cmd":"ping"}))?;
        ensure_ok(&reply)
    }

    /// 创建会话，返回会话 id。
    pub fn create(
        &mut self,
        program: &str,
        args: &[String],
        agent: &str,
        workspace: &str,
    ) -> std::io::Result<String> {
        let reply = self.call(json!({
            "cmd":"create","program":program,"args":args,"agent":agent,"workspace":workspace
        }))?;
        ensure_ok(&reply)?;
        reply["session"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "missing session"))
    }

    /// 列出会话。
    pub fn list(&mut self) -> std::io::Result<Vec<SessionRow>> {
        let reply = self.call(json!({"cmd":"list"}))?;
        ensure_ok(&reply)?;
        let rows = reply["sessions"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(|row| SessionRow {
                id: row["id"].as_str().unwrap_or_default().to_string(),
                agent: row["agent"].as_str().unwrap_or_default().to_string(),
                workspace: row["workspace"].as_str().unwrap_or_default().to_string(),
                pid: row["pid"].as_u64().unwrap_or(0) as u32,
                exit_code: row["exit_code"].as_i64().map(|v| v as i32),
            })
            .collect();
        Ok(rows)
    }

    /// 订阅会话：返回（回放，实时事件通道）。使用独立连接，不阻塞控制命令。
    pub fn subscribe(
        &mut self,
        session: &str,
        from: u64,
    ) -> std::io::Result<(Vec<EventRecord>, Receiver<EventRecord>)> {
        let stream = UnixStream::connect(&self.path)?;
        let mut writer = stream.try_clone()?;
        let mut reader = BufReader::new(stream);
        writeln!(
            writer,
            "{}",
            json!({"cmd":"subscribe","session":session,"from":from})
        )?;
        writer.flush()?;
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let reply: Value = serde_json::from_str(&line)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        ensure_ok(&reply)?;
        let replay: Vec<EventRecord> = reply["replay"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|v| serde_json::from_value(v).ok())
            .collect();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let Ok(value) = serde_json::from_str::<Value>(&line) else {
                            continue;
                        };
                        let Some(record) = value.get("record") else {
                            continue;
                        };
                        let Ok(record) = serde_json::from_value::<EventRecord>(record.clone())
                        else {
                            continue;
                        };
                        if tx.send(record).is_err() {
                            break;
                        }
                    }
                }
            }
        });
        Ok((replay, rx))
    }

    /// 写入输入。
    pub fn input(&mut self, session: &str, data: &str) -> std::io::Result<()> {
        let reply = self.call(json!({"cmd":"input","session":session,"data":data}))?;
        ensure_ok(&reply)
    }

    /// 调整 PTY 尺寸。
    pub fn resize(&mut self, session: &str, rows: u16, cols: u16) -> std::io::Result<()> {
        let reply = self.call(json!({"cmd":"resize","session":session,"rows":rows,"cols":cols}))?;
        ensure_ok(&reply)
    }

    /// 终止会话。
    pub fn kill(&mut self, session: &str) -> std::io::Result<()> {
        let reply = self.call(json!({"cmd":"kill","session":session}))?;
        ensure_ok(&reply)
    }
}

fn ensure_ok(reply: &Value) -> std::io::Result<()> {
    if reply["ok"].as_bool() == Some(true) {
        Ok(())
    } else {
        Err(std::io::Error::other(
            reply["error"]
                .as_str()
                .unwrap_or("daemon error")
                .to_string(),
        ))
    }
}
