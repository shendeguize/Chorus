//! Chorus daemon 客户端：NDJSON 控制面，支持 Unix socket 与 TCP 两种传输。
//!
//! - 控制命令与事件订阅使用**两条连接**（daemon 在订阅连接上只推送事件，不再接受命令）；
//! - 逐字节读取一行，避免为“读 + 写”拆分同一连接（Windows 无 UnixStream 克隆语义）。

#![forbid(unsafe_code)]

use std::io::{Read, Write};
#[cfg(unix)]
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};

use chorus_proto::EventRecord;
use serde_json::{Value, json};

/// 传输抽象：UnixStream / TcpStream。
pub trait Transport: Read + Write + Send {}
impl<T: Read + Write + Send> Transport for T {}

type Connector = Arc<dyn Fn() -> std::io::Result<Box<dyn Transport>> + Send + Sync>;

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
    /// 是否为 daemon 重启后发现的中断会话（可用 `resume` 恢复）。
    pub interrupted: bool,
    /// 创建时间（unix ms）；0 表示未知（中断会话）。
    pub created_ms: u64,
}

/// daemon 客户端。
pub struct DaemonClient {
    connector: Connector,
    stream: Box<dyn Transport>,
    buf: Vec<u8>,
    token: Option<String>,
    /// 从回复中学习到的 daemon 协议主版本。
    remote_proto: Option<u16>,
    /// 从回复中学习到的 daemon 版本号。
    remote_version: Option<String>,
}

impl DaemonClient {
    /// 通过 Unix socket 连接（仅 Unix）。
    #[cfg(unix)]
    pub fn connect_unix(path: impl AsRef<Path>) -> std::io::Result<Self> {
        use std::os::unix::net::UnixStream;
        let path = path.as_ref().to_path_buf();
        let connector_path = path.clone();
        let connector: Connector = Arc::new(move || {
            let stream = UnixStream::connect(&connector_path)?;
            Ok(Box::new(stream) as Box<dyn Transport>)
        });
        let stream = (connector)()?;
        Ok(Self::from_parts(connector, stream))
    }

    /// 通过 TCP 连接（跨平台）。
    pub fn connect_tcp(addr: impl Into<String>) -> std::io::Result<Self> {
        use std::net::TcpStream;
        let addr = addr.into();
        let connector_addr = addr.clone();
        let connector: Connector = Arc::new(move || {
            let stream = TcpStream::connect(&connector_addr)?;
            stream.set_nodelay(true).ok();
            Ok(Box::new(stream) as Box<dyn Transport>)
        });
        let stream = (connector)()?;
        Ok(Self::from_parts(connector, stream))
    }

    fn from_parts(connector: Connector, stream: Box<dyn Transport>) -> Self {
        Self {
            connector,
            stream,
            buf: Vec::with_capacity(256),
            token: None,
            remote_proto: None,
            remote_version: None,
        }
    }

    fn read_line(&mut self) -> std::io::Result<String> {
        read_line(&mut self.stream, &mut self.buf)?
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "daemon closed"))
    }

    /// 发送一条命令并读取一行 JSON 响应。
    pub fn call(&mut self, request: Value) -> std::io::Result<Value> {
        writeln!(self.stream, "{request}")?;
        self.stream.flush()?;
        let line = self.read_line()?;
        let reply: Value = serde_json::from_str(&line)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        if let Some(proto) = reply.get("proto").and_then(Value::as_u64) {
            self.remote_proto = Some(proto as u16);
        }
        if let Some(version) = reply.get("version").and_then(Value::as_str) {
            self.remote_version = Some(version.to_string());
        }
        Ok(reply)
    }

    /// 从回复中学习到的 daemon 协议主版本（尚未通信则为 None）。
    pub fn remote_proto(&self) -> Option<u16> {
        self.remote_proto
    }

    /// 从回复中学习到的 daemon 版本号。
    pub fn remote_version(&self) -> Option<&str> {
        self.remote_version.as_deref()
    }

    /// 协议是否不兼容（daemon 主版本与客户端不一致）。
    pub fn protocol_mismatch(&self) -> bool {
        matches!(self.remote_proto, Some(proto) if proto != chorus_proto::PROTO_MAJOR)
    }

    /// 用已有 token 认证（TCP 连接必须调用）。
    pub fn authenticate(&mut self, token: &str) -> std::io::Result<()> {
        ensure_ok(&self.call(json!({"cmd":"hello","token":token}))?)?;
        self.token = Some(token.to_string());
        Ok(())
    }

    /// 用一次性配对码换取设备 token（成功即认证），返回 token。
    pub fn pair(&mut self, code: &str, name: &str) -> std::io::Result<String> {
        let reply = self.call(json!({"cmd":"pair","code":code,"name":name}))?;
        ensure_ok(&reply)?;
        let token = reply["token"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "missing token"))?;
        self.token = Some(token.clone());
        Ok(token)
    }

    /// 本机设备公钥（E2EE 交换用）。
    pub fn device_pubkey(&mut self) -> std::io::Result<String> {
        let reply = self.call(json!({"cmd":"device-pubkey"}))?;
        ensure_ok(&reply)?;
        reply["pubkey"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "missing pubkey"))
    }

    /// 写入凭据。
    pub fn vault_set(&mut self, name: &str, value: &str) -> std::io::Result<()> {
        ensure_ok(&self.call(json!({"cmd":"vault-set","name":name,"value":value}))?)
    }

    /// 读取凭据（不存在返回 None）。
    pub fn vault_get(&mut self, name: &str) -> std::io::Result<Option<String>> {
        let reply = self.call(json!({"cmd":"vault-get","name":name}))?;
        ensure_ok(&reply)?;
        Ok(reply["value"].as_str().map(str::to_string))
    }

    /// 列出凭据名。
    pub fn vault_list(&mut self) -> std::io::Result<Vec<String>> {
        let reply = self.call(json!({"cmd":"vault-list"}))?;
        ensure_ok(&reply)?;
        Ok(reply["names"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect())
    }

    /// 导出凭据给目标设备（密文 hex）。
    pub fn vault_export(&mut self, to: &str) -> std::io::Result<String> {
        let reply = self.call(json!({"cmd":"vault-export","to":to}))?;
        ensure_ok(&reply)?;
        reply["sealed"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "missing sealed"))
    }

    /// 保险库状态（版本/条数/设备公钥/已配对 peers）。
    pub fn vault_status(&mut self) -> std::io::Result<Value> {
        let reply = self.call(json!({"cmd":"vault-status"}))?;
        ensure_ok(&reply)?;
        Ok(reply)
    }

    /// 已配对设备公钥列表。
    pub fn peers(&mut self) -> std::io::Result<Vec<String>> {
        let reply = self.call(json!({"cmd":"peers"}))?;
        ensure_ok(&reply)?;
        Ok(reply["peers"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect())
    }

    /// 生成给对端的同步包（含发送方/序号，可防重放）。
    pub fn sync_bundle(&mut self, peer: &str) -> std::io::Result<String> {
        let reply = self.call(json!({"cmd":"sync-bundle","peer":peer}))?;
        ensure_ok(&reply)?;
        reply["sealed"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "missing sealed"))
    }

    /// 已配对设备详情（pubkey/addr/key_epoch）。
    pub fn peers_detailed(&mut self) -> std::io::Result<Vec<Value>> {
        let reply = self.call(json!({"cmd":"peers"}))?;
        ensure_ok(&reply)?;
        Ok(reply["detailed"].as_array().cloned().unwrap_or_default())
    }

    /// 轮换本地主密钥，返回新版本号。
    pub fn vault_rotate(&mut self) -> std::io::Result<u64> {
        let reply = self.call(json!({"cmd":"vault-rotate"}))?;
        ensure_ok(&reply)?;
        Ok(reply["version"].as_u64().unwrap_or(0))
    }

    /// 导入其它设备密文，返回条数。
    pub fn vault_import(&mut self, sealed: &str) -> std::io::Result<u64> {
        let reply = self.call(json!({"cmd":"vault-import","sealed":sealed}))?;
        ensure_ok(&reply)?;
        Ok(reply["imported"].as_u64().unwrap_or(0))
    }

    /// 发起配对：返回（配对 id, 短码）。
    pub fn pair_initiate(&mut self, peer: &str) -> std::io::Result<(String, String)> {
        self.pair_initiate_with_addr(peer, None)
    }

    /// 发起配对并记录对端地址（用于网络自动同步）。
    pub fn pair_initiate_with_addr(
        &mut self,
        peer: &str,
        addr: Option<&str>,
    ) -> std::io::Result<(String, String)> {
        let mut request = json!({"cmd":"pair-initiate","peer":peer});
        if let Some(addr) = addr {
            request["addr"] = json!(addr);
        }
        let reply = self.call(request)?;
        ensure_ok(&reply)?;
        Ok((
            reply["id"].as_str().unwrap_or_default().to_string(),
            reply["code"].as_str().unwrap_or_default().to_string(),
        ))
    }

    /// 确认配对：返回发给对端的密文。
    pub fn pair_confirm(&mut self, id: &str) -> std::io::Result<String> {
        let reply = self.call(json!({"cmd":"pair-confirm","id":id}))?;
        ensure_ok(&reply)?;
        reply["sealed"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "missing sealed"))
    }

    /// 完成配对：导入对端密文，返回条数。
    pub fn pair_complete(&mut self, id: &str, sealed: &str) -> std::io::Result<u64> {
        let reply = self.call(json!({"cmd":"pair-complete","id":id,"sealed":sealed}))?;
        ensure_ok(&reply)?;
        Ok(reply["imported"].as_u64().unwrap_or(0))
    }

    /// 配对状态。
    pub fn pair_status(&mut self, id: &str) -> std::io::Result<Value> {
        let reply = self.call(json!({"cmd":"pair-status","id":id}))?;
        ensure_ok(&reply)?;
        Ok(reply["status"].clone())
    }

    /// 与对端公钥的配对短码。
    pub fn pairing_code(&mut self, peer: &str) -> std::io::Result<String> {
        let reply = self.call(json!({"cmd":"pairing-code","peer":peer}))?;
        ensure_ok(&reply)?;
        reply["code"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "missing code"))
    }

    /// 插件加载审计（最近 `limit` 条）。
    pub fn audit(&mut self, limit: usize) -> std::io::Result<Vec<Value>> {
        let reply = self.call(json!({"cmd":"audit","limit":limit}))?;
        ensure_ok(&reply)?;
        Ok(reply["entries"].as_array().cloned().unwrap_or_default())
    }

    /// 按来源与时间窗口过滤统一审计。
    pub fn audit_unified_window(
        &mut self,
        limit: usize,
        source: Option<&str>,
        since_ms: Option<u64>,
        until_ms: Option<u64>,
    ) -> std::io::Result<Vec<Value>> {
        let mut request = json!({"cmd":"audit","limit":limit});
        if let Some(source) = source {
            request["source"] = json!(source);
        }
        if let Some(since) = since_ms {
            request["since_ms"] = json!(since);
        }
        if let Some(until) = until_ms {
            request["until_ms"] = json!(until);
        }
        let reply = self.call(request)?;
        ensure_ok(&reply)?;
        Ok(reply["unified"].as_array().cloned().unwrap_or_default())
    }

    /// 会话快照（元信息 + 最近输出，用于压缩后的 UI 恢复）。
    pub fn snapshot(&mut self, session: &str, tail_bytes: usize) -> std::io::Result<Value> {
        let reply =
            self.call(json!({"cmd":"snapshot","session":session,"tail_bytes":tail_bytes}))?;
        ensure_ok(&reply)?;
        Ok(reply["snapshot"].clone())
    }

    /// 列出已注册设备（id 为 token 摘要前缀）。
    pub fn devices(&mut self) -> std::io::Result<Vec<Value>> {
        let reply = self.call(json!({"cmd":"devices"}))?;
        ensure_ok(&reply)?;
        Ok(reply["devices"].as_array().cloned().unwrap_or_default())
    }

    /// 按 id 前缀吊销设备，返回剩余设备数。
    pub fn revoke_device(&mut self, id: &str) -> std::io::Result<u64> {
        let reply = self.call(json!({"cmd":"device-revoke","id":id}))?;
        ensure_ok(&reply)?;
        Ok(reply["remaining"].as_u64().unwrap_or(0))
    }

    /// 列出已装配插件。
    pub fn plugins(&mut self) -> std::io::Result<Vec<Value>> {
        let reply = self.call(json!({"cmd":"plugins"}))?;
        ensure_ok(&reply)?;
        Ok(reply["plugins"].as_array().cloned().unwrap_or_default())
    }

    /// 执行 wasm 插件的 `run()`，返回其整数结果。
    pub fn plugin_run(&mut self, id: &str) -> std::io::Result<i32> {
        let reply = self.call(json!({"cmd":"plugin-run","id":id}))?;
        ensure_ok(&reply)?;
        reply["result"]
            .as_i64()
            .map(|v| v as i32)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "missing result"))
    }

    /// 审批自动通过策略：列出。
    pub fn approval_policy(&mut self) -> std::io::Result<Vec<String>> {
        let reply = self.call(json!({"cmd":"approval-policy","action":"list"}))?;
        ensure_ok(&reply)?;
        Ok(reply["policy"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|value| value.as_str().map(str::to_string))
            .collect())
    }

    /// 审批自动通过策略：允许某工作区前缀。
    pub fn approval_policy_allow(&mut self, workspace: &str) -> std::io::Result<Vec<String>> {
        let reply =
            self.call(json!({"cmd":"approval-policy","action":"allow","workspace":workspace}))?;
        ensure_ok(&reply)?;
        Ok(reply["policy"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|value| value.as_str().map(str::to_string))
            .collect())
    }

    /// 审批自动通过策略：移除某工作区前缀。
    pub fn approval_policy_deny(&mut self, workspace: &str) -> std::io::Result<Vec<String>> {
        let reply =
            self.call(json!({"cmd":"approval-policy","action":"deny","workspace":workspace}))?;
        ensure_ok(&reply)?;
        Ok(reply["policy"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|value| value.as_str().map(str::to_string))
            .collect())
    }

    /// 运行时自检（doctor）。
    pub fn doctor(&mut self) -> std::io::Result<Value> {
        // 自检失败时 daemon 会返回 ok=false，但检查明细仍需展示给用户
        self.call(json!({"cmd":"doctor"}))
    }

    /// 存储统计（会话日志与数据目录）。
    pub fn storage(&mut self) -> std::io::Result<Value> {
        let reply = self.call(json!({"cmd":"storage"}))?;
        ensure_ok(&reply)?;
        Ok(reply)
    }

    /// 清理已退出会话日志，保留最近 `keep` 个。
    /// 清理已退出会话；`keep` 为 None 时由 daemon 决定（尊重 CHORUS_STORAGE_KEEP）。
    pub fn prune_sessions_opt(&mut self, keep: Option<usize>) -> std::io::Result<usize> {
        let mut payload = json!({"cmd":"prune"});
        if let Some(keep) = keep {
            payload["keep"] = json!(keep);
        }
        let reply = self.call(payload)?;
        ensure_ok(&reply)?;
        Ok(reply["removed"].as_u64().unwrap_or(0) as usize)
    }

    /// 审批策略变更历史（JSONL 行）。
    pub fn approval_policy_history(&mut self) -> std::io::Result<Vec<String>> {
        let reply = self.call(json!({"cmd":"policy-history"}))?;
        ensure_ok(&reply)?;
        Ok(reply["history"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|value| value.as_str().map(str::to_string))
            .collect())
    }

    /// 回放会话事件（调试/审计用）。
    pub fn replay_meta(
        &mut self,
        session: &str,
        from: u64,
    ) -> std::io::Result<Vec<chorus_proto::EventRecord>> {
        let reply = self.call(json!({"cmd":"events","session":session,"from":from,"meta":true}))?;
        ensure_ok(&reply)?;
        let records = reply["records"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(serde_json::from_value)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(records)
    }

    /// 会话成果（由 daemon 用共享 report 逻辑解析）。
    pub fn results(&mut self, session: &str) -> std::io::Result<Value> {
        let reply = self.call(json!({"cmd":"results","session":session}))?;
        ensure_ok(&reply)?;
        Ok(reply)
    }

    /// 配置快照（含默认值与合法性）。
    pub fn config(&mut self) -> std::io::Result<Value> {
        let reply = self.call(json!({"cmd":"config"}))?;
        ensure_ok(&reply)?;
        Ok(reply["config"].clone())
    }

    /// 诊断包（doctor/info/storage/sessions/audit 聚合）。
    pub fn diagnostics(&mut self) -> std::io::Result<Value> {
        let reply = self.call(json!({"cmd":"diagnostics"}))?;
        ensure_ok(&reply)?;
        Ok(reply)
    }

    /// 分页回放事件：返回本页记录与下一页起点（None 表示结束）。
    pub fn replay_page(
        &mut self,
        session: &str,
        from: u64,
        limit: usize,
        meta: bool,
    ) -> std::io::Result<(Vec<chorus_proto::EventRecord>, Option<u64>)> {
        let reply = self.call(json!({
            "cmd":"events",
            "session":session,
            "from":from,
            "limit":limit,
            "meta":meta,
        }))?;
        ensure_ok(&reply)?;
        let records = reply["records"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(serde_json::from_value)
            .collect::<Result<Vec<_>, _>>()?;
        let next = reply["next_seq"].as_u64();
        Ok((records, next))
    }

    /// 回放事件（含 PTY 负载；大日志可能超出单行长度限制）。
    pub fn replay(
        &mut self,
        session: &str,
        from: u64,
    ) -> std::io::Result<Vec<chorus_proto::EventRecord>> {
        let reply = self.call(json!({"cmd":"events","session":session,"from":from}))?;
        ensure_ok(&reply)?;
        let records = reply["records"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(serde_json::from_value)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(records)
    }

    /// 记录一次工具调用事件。
    pub fn emit_tool_call(
        &mut self,
        session: &str,
        tool: &str,
        args: &str,
    ) -> std::io::Result<u64> {
        let reply =
            self.call(json!({"cmd":"tool-call","session":session,"tool":tool,"args":args}))?;
        ensure_ok(&reply)?;
        Ok(reply["seq"].as_u64().unwrap_or(0))
    }

    /// 记录一次审批请求事件。
    pub fn emit_approval_request(&mut self, session: &str, reason: &str) -> std::io::Result<u64> {
        let reply =
            self.call(json!({"cmd":"approval-request","session":session,"reason":reason}))?;
        ensure_ok(&reply)?;
        Ok(reply["seq"].as_u64().unwrap_or(0))
    }

    /// 记录审批结论。
    pub fn emit_approval_resolved(
        &mut self,
        session: &str,
        approved: bool,
    ) -> std::io::Result<u64> {
        let reply =
            self.call(json!({"cmd":"approval-resolve","session":session,"approved":approved}))?;
        ensure_ok(&reply)?;
        Ok(reply["seq"].as_u64().unwrap_or(0))
    }

    /// 恢复一个中断会话，返回新会话 id。
    pub fn resume(&mut self, session: &str) -> std::io::Result<String> {
        let reply = self.call(json!({"cmd":"resume","session":session}))?;
        ensure_ok(&reply)?;
        reply["session"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "missing session"))
    }

    /// 健康检查。
    pub fn ping(&mut self) -> std::io::Result<()> {
        ensure_ok(&self.call(json!({"cmd":"ping"}))?)
    }

    /// 创建会话，返回会话 id。
    pub fn create(
        &mut self,
        program: &str,
        args: &[String],
        agent: &str,
        workspace: &str,
    ) -> std::io::Result<String> {
        self.create_with_worktree(program, args, agent, workspace, false)
    }

    /// 创建会话；`worktree=true` 时为它在仓库内建独立 git worktree。
    pub fn create_with_worktree(
        &mut self,
        program: &str,
        args: &[String],
        agent: &str,
        workspace: &str,
        worktree: bool,
    ) -> std::io::Result<String> {
        let reply = self.call(json!({
            "cmd":"create","program":program,"args":args,"agent":agent,"workspace":workspace,
            "worktree": worktree
        }))?;
        ensure_ok(&reply)?;
        reply["session"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "missing session"))
    }

    /// 跨会话搜索：返回命中列表（含 session/agent/line_no/text）。
    pub fn search(
        &mut self,
        query: &str,
        session: Option<&str>,
        max_hits: usize,
    ) -> std::io::Result<Value> {
        let mut payload = json!({
            "cmd": "search",
            "query": query,
            "max_hits": max_hits,
        });
        if let Some(id) = session {
            payload["session"] = json!(id);
        }
        let reply = self.call(payload)?;
        ensure_ok(&reply)?;
        Ok(reply)
    }

    /// 列出 agent 适配器探测结果。
    pub fn agents(&mut self) -> std::io::Result<Vec<Value>> {
        let reply = self.call(json!({"cmd":"agents"}))?;
        ensure_ok(&reply)?;
        Ok(reply["agents"].as_array().cloned().unwrap_or_default())
    }

    /// 强制重新探测 agent 目录（跳过 daemon 缓存）。
    pub fn agents_refresh(&mut self) -> std::io::Result<Vec<Value>> {
        let reply = self.call(json!({"cmd":"agents","refresh":true}))?;
        ensure_ok(&reply)?;
        Ok(reply["agents"].as_array().cloned().unwrap_or_default())
    }

    /// 列出会话（含健康信息：成果数、待审批）。
    pub fn list_health(&mut self) -> std::io::Result<Vec<Value>> {
        self.list_health_with(false)
    }

    /// 列出会话（含健康/成果计数）；`all` 时连磁盘上的历史会话一起返回。
    pub fn list_health_with(&mut self, all: bool) -> std::io::Result<Vec<Value>> {
        let reply = self.call(json!({"cmd":"list","health":true,"all":all}))?;
        ensure_ok(&reply)?;
        Ok(reply["sessions"].as_array().cloned().unwrap_or_default())
    }

    /// 列出会话。
    pub fn list(&mut self) -> std::io::Result<Vec<SessionRow>> {
        self.list_with(false)
    }

    /// 列出会话，包含磁盘上的历史（已退出）会话。
    /// 导出成果/报告这类命令必须用它：用户往往在会话跑完之后才导出。
    pub fn list_all(&mut self) -> std::io::Result<Vec<SessionRow>> {
        self.list_with(true)
    }

    /// 列出会话；`all` 时连磁盘上的历史会话一起返回。
    pub fn list_with(&mut self, all: bool) -> std::io::Result<Vec<SessionRow>> {
        let reply = self.call(json!({"cmd":"list", "all": all}))?;
        ensure_ok(&reply)?;
        Ok(reply["sessions"]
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
                interrupted: row["interrupted"].as_bool().unwrap_or(false),
                created_ms: row["created_ms"].as_u64().unwrap_or(0),
            })
            .collect())
    }

    /// 订阅会话：返回（回放，实时事件通道）。使用独立连接。
    pub fn subscribe(
        &mut self,
        session: &str,
        from: u64,
    ) -> std::io::Result<(Vec<EventRecord>, Receiver<EventRecord>)> {
        let mut stream = (self.connector)()?;
        if let Some(token) = &self.token {
            writeln!(stream, "{}", json!({"cmd":"hello","token":token}))?;
            stream.flush()?;
            let mut hello_buf = Vec::new();
            let line = read_line(&mut stream, &mut hello_buf)?.ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "no hello reply")
            })?;
            let reply: Value = serde_json::from_str(&line)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
            ensure_ok(&reply)?;
        }
        writeln!(
            stream,
            "{}",
            json!({"cmd":"subscribe","session":session,"from":from})
        )?;
        stream.flush()?;
        let mut buf = Vec::new();
        let line = read_line(&mut stream, &mut buf)?
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "no reply"))?;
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
            let mut buf = Vec::new();
            while let Ok(Some(line)) = read_line(&mut stream, &mut buf) {
                let Ok(value) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                let Some(record) = value.get("record") else {
                    continue;
                };
                let Ok(record) = serde_json::from_value::<EventRecord>(record.clone()) else {
                    continue;
                };
                if tx.send(record).is_err() {
                    break;
                }
            }
        });
        Ok((replay, rx))
    }

    /// 写入输入。
    pub fn input(&mut self, session: &str, data: &str) -> std::io::Result<()> {
        ensure_ok(&self.call(json!({"cmd":"input","session":session,"data":data}))?)
    }

    /// 调整 PTY 尺寸。
    pub fn resize(&mut self, session: &str, rows: u16, cols: u16) -> std::io::Result<()> {
        ensure_ok(&self.call(json!({"cmd":"resize","session":session,"rows":rows,"cols":cols}))?)
    }

    /// 终止会话。
    pub fn kill(&mut self, session: &str) -> std::io::Result<()> {
        ensure_ok(&self.call(json!({"cmd":"kill","session":session}))?)
    }
}

fn read_line<R: Read>(stream: &mut R, buf: &mut Vec<u8>) -> std::io::Result<Option<String>> {
    loop {
        let mut byte = [0u8; 1];
        match stream.read(&mut byte) {
            Ok(0) => return Ok(None),
            Ok(_) => {
                if byte[0] == b'\n' {
                    let line = String::from_utf8_lossy(buf).into_owned();
                    buf.clear();
                    return Ok(Some(line));
                }
                buf.push(byte[0]);
                if buf.len() > 8 * 1024 * 1024 {
                    return Err(std::io::Error::other("line too long"));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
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

#[cfg(test)]
mod protocol_tests {
    use super::{ensure_ok, read_line};
    use serde_json::json;

    /// 单行完整消息：读到换行即返回，且不包含换行本身。
    #[test]
    fn read_line_splits_on_newline() {
        let mut input = &b"hello\nworld\n"[..];
        let mut buf = Vec::new();
        assert_eq!(
            read_line(&mut input, &mut buf).unwrap().as_deref(),
            Some("hello")
        );
        assert_eq!(
            read_line(&mut input, &mut buf).unwrap().as_deref(),
            Some("world")
        );
        assert_eq!(read_line(&mut input, &mut buf).unwrap(), None);
    }

    /// 消息跨多次 read（模拟 TCP 分片）：必须能正确拼接。
    #[test]
    fn read_line_handles_fragmented_stream() {
        // 每次只能读 1 字节的流
        struct Drip(&'static [u8], usize);
        impl std::io::Read for Drip {
            fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
                if self.1 >= self.0.len() {
                    return Ok(0);
                }
                out[0] = self.0[self.1];
                self.1 += 1;
                Ok(1)
            }
        }
        let mut stream = Drip(b"{\"ok\":true}\n", 0);
        let mut buf = Vec::new();
        let line = read_line(&mut stream, &mut buf).unwrap();
        assert_eq!(line.as_deref(), Some("{\"ok\":true}"));
    }

    /// 空行必须返回空串而不是被跳过（daemon 可能发空行做心跳）。
    #[test]
    fn read_line_returns_empty_line() {
        let mut input = &b"\n"[..];
        let mut buf = Vec::new();
        assert_eq!(
            read_line(&mut input, &mut buf).unwrap().as_deref(),
            Some("")
        );
    }

    /// 超长行必须报错而不是无限增长内存（8 MiB 上限）。
    #[test]
    fn read_line_rejects_oversized_line() {
        let big = vec![b'x'; 8 * 1024 * 1024 + 10];
        let mut input = &big[..];
        let mut buf = Vec::new();
        let err = read_line(&mut input, &mut buf).expect_err("超长行必须报错");
        assert!(
            err.to_string().contains("too long"),
            "错误信息应说明过长: {err}"
        );
    }

    /// `ok: true` 视为成功；其余一律报错，且优先透出 daemon 给的 error 文案。
    #[test]
    fn ensure_ok_accepts_true_only() {
        assert!(ensure_ok(&json!({"ok": true})).is_ok());
        let err = ensure_ok(&json!({"ok": false, "error": "token 不匹配"})).unwrap_err();
        assert_eq!(err.to_string(), "token 不匹配");
    }

    /// 缺少 ok 字段时也要报错（不能当成成功）。
    #[test]
    fn ensure_ok_rejects_missing_field() {
        assert!(ensure_ok(&json!({})).is_err());
        assert!(ensure_ok(&json!({"ok": "yes"})).is_err());
    }
}
