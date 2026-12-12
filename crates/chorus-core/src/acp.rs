//! ACP（Agent Client Protocol）后端：让 stdio JSON-RPC 的 agent 复用同一套会话逻辑。
//!
//! ACP agent（如 `claude-agent-acp`）不说终端控制序列，而是 JSON-RPC over stdio：
//! 必须依次发 `initialize` → `session/new` → `session/prompt`，
//! 响应以 `session/update` 通知（`agent_message_chunk`）流式返回。
//!
//! 本模块把它们**转换成可读文本字节**，通过与会话内核约定的输出通道（`Receiver<Vec<u8>>`）
//! 推送 —— 于是桌面 / TUI / Web / WASM 全部无需改动（它们本来就只消费 PythChunk 事件流）。
//!
//! 设计取舍（ADR-0010）：协议差异只收敛在 daemon/内核这一层，不要求五个前端各写一套 ACP。

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use chorus_host::HostError;
use serde_json::{Value, json};

use crate::session::AgentBackend;

/// ACP 会话：持有子进程、stdin 与后台读线程。
pub struct AcpSession {
    child: Child,
    stdin: ChildStdin,
    /// 输出通道（已抽取给会话内核；ACP 用不到 take_output 的返回值）。
    output: Option<Receiver<Vec<u8>>>,
    /// 已创建的 ACP 会话 id。
    acp_session_id: String,
    next_id: u64,
    /// 读线程是否已结束（诊断用）。
    reader_done: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// ACP 工具权限请求（`session/request_permission`）。
    ///
    /// 会话内核需要把它转成统一的 `ApprovalRequested` 事件；
    /// 若直接忽略，agent 会一直等在那里（表现为「界面卡住」）。
    permissions: std::sync::mpsc::Receiver<AcpPermissionRequest>,
}

/// 一条 ACP 权限请求（工具调用审批）。
#[derive(Debug, Clone)]
pub struct AcpPermissionRequest {
    /// JSON-RPC 请求 id（回复时必须带上）。
    pub rpc_id: u64,
    /// 工具名（如 `Write`）。
    pub tool: String,
    /// 人类可读标题（如 `Write /path/to/file`）。
    pub title: String,
    /// 可选项（optionId + 是否允许）。
    pub options: Vec<AcpPermissionOption>,
    /// 工具将要造成的文件改动（ACP 会在 `toolCall.content` 里给出 diff）。
    ///
    /// 审批一个写文件操作时，用户必须能看到「会改什么」——
    /// 只显示 `Write /path` 等于让人盲签。
    pub diffs: Vec<AcpDiff>,
}

/// 一处文件改动。
#[derive(Debug, Clone)]
pub struct AcpDiff {
    /// 目标文件路径。
    pub path: String,
    /// 改动前内容（新建文件时为 None）。
    pub old_text: Option<String>,
    /// 改动后内容。
    pub new_text: String,
}

impl AcpDiff {
    /// 摘要：新增/修改 + 路径 + 增删行数（审批提示用，避免把整个 diff 塞进事件）。
    pub fn summary(&self) -> String {
        let old_lines = self.old_text.as_deref().map(count_lines).unwrap_or(0);
        let new_lines = count_lines(&self.new_text);
        let kind = if self.old_text.is_none() {
            "新增"
        } else {
            "修改"
        };
        format!("{kind} {}（{old_lines} → {new_lines} 行）", self.path)
    }

    /// 预览：最多 `limit` 行的改动内容，供审批面板展开查看。
    pub fn preview(&self, limit: usize) -> String {
        let mut out = String::new();
        if let Some(old) = &self.old_text {
            for line in old.lines().take(limit) {
                out.push_str(&format!("- {line}\n"));
            }
        }
        for line in self.new_text.lines().take(limit) {
            out.push_str(&format!("+ {line}\n"));
        }
        out
    }
}

fn count_lines(text: &str) -> usize {
    if text.is_empty() {
        0
    } else {
        text.lines().count()
    }
}

/// 权限选项。
#[derive(Debug, Clone)]
pub struct AcpPermissionOption {
    /// 回传用的 id（如 `allow-once`）。
    pub option_id: String,
    /// 是否代表「允许」。
    pub allow: bool,
}

impl AcpSession {
    /// 取出一条待处理的权限请求（非阻塞）。
    pub fn try_permission(&self) -> Option<AcpPermissionRequest> {
        self.permissions.try_recv().ok()
    }

    /// 回复权限请求：`allow=true` 选第一个 allow 选项，否则选 reject 选项。
    pub fn respond_permission(
        &mut self,
        req: &AcpPermissionRequest,
        allow: bool,
    ) -> Result<(), HostError> {
        let chosen = req
            .options
            .iter()
            .find(|option| option.allow == allow)
            .map(|option| option.option_id.clone())
            .ok_or_else(|| {
                HostError::Io(format!(
                    "权限请求没有匹配的选项（allow={allow}）: {:?}",
                    req.options
                ))
            })?;
        self.send_raw(&json!({
            "jsonrpc": "2.0",
            "id": req.rpc_id,
            "result": {"outcome": {"outcome": "selected", "optionId": chosen}},
        }))
    }

    /// 当前 ACP 会话 id（用于持久化，`resume` 时传给 `session/load`）。
    pub fn acp_session_id(&self) -> &str {
        &self.acp_session_id
    }

    /// 读线程是否已结束（agent 是否已停止产出）。
    pub fn reader_finished(&self) -> bool {
        self.reader_done.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl AcpSession {
    /// 启动 ACP agent 并完成握手。
    ///
    /// `resume_session` 非空时先尝试 `session/load`（跨进程恢复对话上下文，
    /// ACP agent 的 `loadSession` 能力实测可用），失败再退回新建。
    ///
    /// 握手期间收到的人类可读文本会作为第一批输出推入通道。
    pub fn spawn(program: &str, workspace: &str) -> Result<Self, HostError> {
        Self::spawn_resuming(program, workspace, None)
    }

    /// 同 [`Self::spawn`]，但可传入上一次的 ACP 会话 id 以恢复上下文。
    pub fn spawn_resuming(
        program: &str,
        workspace: &str,
        resume_session: Option<&str>,
    ) -> Result<Self, HostError> {
        let mut child = Command::new(program)
            .current_dir(workspace)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| HostError::Io(format!("ACP 启动失败: {err}")))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| HostError::Io("ACP 缺少 stdin".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| HostError::Io("ACP 缺少 stdout".into()))?;

        let (tx, rx) = channel::<Vec<u8>>();
        let (perm_tx, perm_rx) = channel::<AcpPermissionRequest>();
        let reader_done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));

        let mut session = Self {
            child,
            stdin,
            output: Some(rx),
            permissions: perm_rx,
            acp_session_id: String::new(),
            next_id: 0,
            reader_done: reader_done.clone(),
        };
        // 握手必须在启动读线程之前完成：否则响应会被读线程消费掉，握手永远拿不到结果。
        let mut reader = BufReader::new(stdout);
        let init = session.call_sync(
            "initialize",
            json!({
                "protocolVersion": 1,
                "clientInfo": {"name": "chorus", "version": env!("CARGO_PKG_VERSION")},
            }),
            &mut reader,
        )?;
        if init.get("result").is_none() {
            return Err(HostError::Io(format!("ACP initialize 失败: {init}")));
        }
        // 优先尝试恢复既有会话（保留对话上下文）；失败则新建。
        let mut restored: Option<String> = None;
        if let Some(previous) = resume_session
            && let Ok(loaded) = session.call_sync(
                "session/load",
                json!({"sessionId": previous, "cwd": workspace, "mcpServers": []}),
                &mut reader,
            )
            && let Some(id) = loaded.pointer("/result/sessionId").and_then(Value::as_str)
        {
            restored = Some(id.to_string());
        }
        let id = match restored {
            Some(id) => id,
            None => {
                let created = session.call_sync(
                    "session/new",
                    json!({"cwd": workspace, "mcpServers": []}),
                    &mut reader,
                )?;
                created
                    .pointer("/result/sessionId")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        HostError::Io(format!("ACP session/new 未返回 sessionId: {created}"))
                    })?
                    .to_string()
            }
        };
        session.acp_session_id = id;

        // 握手完成后移交读线程：把后续通知转成文本字节推给会话内核。
        let done_flag = reader_done;
        std::thread::spawn(move || {
            for line in reader.lines().map_while(Result::ok) {
                // 权限请求必须单独上报：它是 JSON-RPC 请求，需要「回复」而不是显示
                if let Some(req) = parse_permission(&line) {
                    if perm_tx.send(req).is_err() {
                        break;
                    }
                    continue;
                }
                if let Some(text) = parse_line(&line)
                    && tx.send(text.into_bytes()).is_err()
                {
                    break;
                }
            }
            done_flag.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        Ok(session)
    }

    fn send_raw(&mut self, payload: &Value) -> Result<(), HostError> {
        self.stdin
            .write_all(payload.to_string().as_bytes())
            .and_then(|_| self.stdin.write_all(b"\n"))
            .and_then(|_| self.stdin.flush())
            .map_err(|err| HostError::Io(format!("ACP 写入失败: {err}")))
    }

    /// 发送 JSON-RPC 请求并**同步等待**匹配 id 的响应（跳过通知）。
    ///
    /// 仅用于握手阶段（此时还没有读线程）。
    fn call_sync(
        &mut self,
        method: &str,
        params: Value,
        reader: &mut BufReader<ChildStdout>,
    ) -> Result<Value, HostError> {
        self.next_id += 1;
        let id = self.next_id;
        self.send_raw(&json!({
            "jsonrpc": "2.0", "id": id, "method": method, "params": params,
        }))?;
        let mut line = String::new();
        // ACP 会在响应前先推若干通知，必须按 id 跳过。
        for _ in 0..1000 {
            line.clear();
            if reader
                .read_line(&mut line)
                .map_err(|err| HostError::Io(format!("ACP 读取失败: {err}")))?
                == 0
            {
                return Err(HostError::Io("ACP 子进程提前退出".into()));
            }
            let Ok(value) = serde_json::from_str::<Value>(line.trim()) else {
                continue;
            };
            if value.get("id").and_then(Value::as_u64) == Some(id) {
                return Ok(value);
            }
        }
        Err(HostError::Io(format!("ACP {method} 无响应")))
    }

    /// 把用户输入包装成 `session/prompt`。
    fn prompt(&mut self, text: &str) -> Result<(), HostError> {
        self.next_id += 1;
        let id = self.next_id;
        self.send_raw(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "session/prompt",
            "params": {
                "sessionId": self.acp_session_id,
                "prompt": [{"type": "text", "text": text}],
            },
        }))
    }
}

/// 解析一行 ACP JSON，抽取可显示文本。
///
/// 覆盖：
/// - `session/update` 的 `agent_message_chunk` / `agent_thought_chunk` / `user_message_chunk`
/// - `session/new` 结果里的 sessionId（写成一行可读提示，便于用户确认已连通）
/// - 错误响应（`error.message`）—— 不要静默吞掉
fn parse_permission(line: &str) -> Option<AcpPermissionRequest> {
    let value: Value = serde_json::from_str(line.trim()).ok()?;
    if value.get("method").and_then(Value::as_str) != Some("session/request_permission") {
        return None;
    }
    let rpc_id = value.get("id").and_then(Value::as_u64)?;
    let params = value.get("params")?;
    let tool_call = params.get("toolCall");
    let tool = tool_call
        .and_then(|call| call.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("tool")
        .to_string();
    let title = tool_call
        .and_then(|call| call.get("title"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            tool_call
                .and_then(|call| call.get("rawInput"))
                .and_then(|raw| raw.get("file_path"))
                .and_then(Value::as_str)
                .map(|path| format!("{tool} {path}"))
        })
        .unwrap_or_else(|| tool.clone());
    let options = params
        .get("options")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    let option_id = row.get("optionId").and_then(Value::as_str)?.to_string();
                    let kind = row.get("kind").and_then(Value::as_str).unwrap_or("");
                    Some(AcpPermissionOption {
                        option_id,
                        allow: kind.starts_with("allow"),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let diffs = tool_call
        .and_then(|call| call.get("content"))
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    if row.get("type").and_then(Value::as_str) != Some("diff") {
                        return None;
                    }
                    Some(AcpDiff {
                        path: row.get("path").and_then(Value::as_str)?.to_string(),
                        old_text: row
                            .get("oldText")
                            .and_then(Value::as_str)
                            .map(str::to_string),
                        new_text: row
                            .get("newText")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Some(AcpPermissionRequest {
        rpc_id,
        tool,
        title,
        options,
        diffs,
    })
}

fn parse_line(line: &str) -> Option<String> {
    let value: Value = serde_json::from_str(line.trim()).ok()?;
    if let Some(update) = value.pointer("/params/update") {
        let kind = update.get("sessionUpdate").and_then(Value::as_str)?;
        if matches!(
            kind,
            "agent_message_chunk" | "agent_thought_chunk" | "user_message_chunk"
        ) {
            return update
                .pointer("/content/text")
                .and_then(Value::as_str)
                .map(str::to_string);
        }
        return None;
    }
    if let Some(err) = value.get("error")
        && let Some(message) = err.get("message").and_then(Value::as_str)
    {
        return Some(format!("[ACP 错误] {message}\n"));
    }
    None
}

impl AgentBackend for AcpSession {
    fn pid(&self) -> u32 {
        self.child.id()
    }

    fn try_wait(&mut self) -> Result<Option<i32>, HostError> {
        match self.child.try_wait() {
            Ok(Some(status)) => Ok(Some(status.code().unwrap_or(-1))),
            Ok(None) => Ok(None),
            Err(err) => Err(HostError::Io(format!("ACP try_wait 失败: {err}"))),
        }
    }

    fn write(&mut self, data: &[u8]) -> Result<(), HostError> {
        // 用户输入按行转成 prompt（保留换行内的完整文本）
        let text = String::from_utf8_lossy(data).to_string();
        let text = text.trim_end_matches(['\r', '\n']);
        if text.is_empty() {
            return Ok(());
        }
        self.prompt(text)
    }

    fn resize(&mut self, _rows: u16, _cols: u16) -> Result<(), HostError> {
        // ACP 无终端尺寸概念
        Ok(())
    }

    fn terminate(&mut self, _grace: Duration) -> Result<bool, HostError> {
        let _ = self.child.kill();
        Ok(self.child.wait().is_ok())
    }

    fn take_output(&mut self) -> Option<Receiver<Vec<u8>>> {
        self.output.take()
    }

    fn take_permission(&mut self) -> Option<AcpPermissionRequest> {
        self.permissions.try_recv().ok()
    }

    fn reply_permission(
        &mut self,
        request: &AcpPermissionRequest,
        allow: bool,
    ) -> Result<(), HostError> {
        self.respond_permission(request, allow)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_agent_message_chunk() {
        let line = r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"hello"}}}}"#;
        assert_eq!(parse_line(line).as_deref(), Some("hello"));
    }

    #[test]
    fn ignores_non_text_updates() {
        let line = r#"{"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"available_commands_update"}}}"#;
        assert!(parse_line(line).is_none());
    }

    #[test]
    fn parses_permission_request() {
        let line = r#"{"jsonrpc":"2.0","id":0,"method":"session/request_permission","params":{"toolCall":{"toolCallId":"c1","name":"Write","title":"Write /tmp/x.txt","kind":"edit"},"options":[{"optionId":"allow-once","name":"Yes","kind":"allow_once"},{"optionId":"reject","name":"No","kind":"reject_once"}]}}"#;
        let req = parse_permission(line).expect("应识别权限请求");
        assert_eq!(req.rpc_id, 0);
        assert_eq!(req.tool, "Write");
        assert!(req.title.contains("/tmp/x.txt"));
        assert_eq!(req.options.len(), 2);
        assert!(req.options[0].allow, "allow_once 应被标记为允许");
        assert!(!req.options[1].allow, "reject_once 应被标记为拒绝");
    }

    #[test]
    fn parses_diff_from_permission_request() {
        let line = r#"{"jsonrpc":"2.0","id":1,"method":"session/request_permission","params":{"toolCall":{"name":"Write","title":"Write /tmp/a.txt","content":[{"type":"diff","path":"/tmp/a.txt","oldText":null,"newText":"hello\nworld\n"}]},"options":[{"optionId":"allow-once","kind":"allow_once"}]}}"#;
        let req = parse_permission(line).expect("权限请求");
        assert_eq!(req.diffs.len(), 1, "应解析出 1 处 diff");
        let diff = &req.diffs[0];
        assert_eq!(diff.path, "/tmp/a.txt");
        assert!(diff.old_text.is_none(), "新建文件 oldText 应为 None");
        let summary = diff.summary();
        assert!(summary.contains("新增"), "summary={summary}");
        assert!(summary.contains("0 → 2 行"), "summary={summary}");
        let preview = diff.preview(5);
        assert!(preview.contains("+ hello"), "preview={preview}");
    }

    #[test]
    fn diff_summary_marks_modification() {
        let diff = AcpDiff {
            path: "/tmp/b.txt".into(),
            old_text: Some("a\nb\n".into()),
            new_text: "a\nc\n".into(),
        };
        let summary = diff.summary();
        assert!(summary.contains("修改"), "summary={summary}");
        assert!(summary.contains("2 → 2 行"), "summary={summary}");
        let preview = diff.preview(10);
        assert!(preview.contains("- b"), "preview={preview}");
        assert!(preview.contains("+ c"), "preview={preview}");
    }

    #[test]
    fn ignores_non_permission_methods() {
        let line = r#"{"jsonrpc":"2.0","method":"session/update","params":{"update":{}}}"#;
        assert!(parse_permission(line).is_none());
    }

    #[test]
    fn surfaces_error_responses() {
        let line = r#"{"jsonrpc":"2.0","id":3,"error":{"code":-32000,"message":"boom"}}"#;
        assert!(parse_line(line).unwrap().contains("boom"));
    }
}
