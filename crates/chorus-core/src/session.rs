//! 会话管理：PTY 生命周期 → 事件日志 → 多订阅者广播。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chorus_host::{HostError, PtySession, PtySpawn};
use chorus_proto::{Event, EventRecord};
use serde_bytes::ByteBuf;

use crate::log::{EventLog, LogError};

/// 内核错误。
#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    /// 日志层错误。
    #[error(transparent)]
    Log(#[from] LogError),
    /// Host 层错误。
    #[error(transparent)]
    Host(#[from] HostError),
    /// 会话不存在。
    #[error("session not found: {0}")]
    NotFound(String),
    /// 内部锁被污染。
    #[error("internal lock poisoned")]
    Poisoned,
    /// 等待超时。
    #[error("operation timed out after {0:?}")]
    Timeout(Duration),
}

/// 会话创建参数（持久化到 `<id>.meta.json`，供 daemon 重启后 resume）。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct SessionMeta {
    program: String,
    args: Vec<String>,
    agent: String,
    workspace: String,
    cwd: Option<String>,
    rows: u16,
    cols: u16,
    /// 退出码。会话退出时写入，供 `prune` 在**日志已压缩**的情况下仍能判定
    /// 「已正常退出」——否则高强度输出的会话永远回收不掉（实测踩到）。
    #[serde(default)]
    exit_code: Option<i32>,
    /// 该会话的独立 git worktree 路径（可选；resume 时复用同一目录）。
    #[serde(default)]
    worktree: Option<String>,
    /// 承载协议（`cli` / `acp`）。
    ///
    /// 必须持久化：resume 时若用错后端，ACP 会话会被当成 PTY 启动 ——
    /// 结果是「running 但永远没有输出」的空会话（实测踩到）。
    #[serde(default = "default_protocol")]
    protocol: String,
    /// ACP 会话 id（仅协议为 acp 时有值）。
    ///
    /// 持久化它才能在 resume 时用 `session/load` 恢复**对话上下文**
    /// （否则只是新建连接，用户会发现模型「忘了」之前说过什么）。
    #[serde(default)]
    acp_session: Option<String>,
}

fn default_protocol() -> String {
    "cli".to_string()
}

/// 移除一个 git worktree 目录：优先 `git worktree remove`，失败则直接删目录。
///
/// 会话被 prune 时调用，避免 `.chorus/worktrees/*` 无限增长占用磁盘。
fn remove_worktree(path: &str) {
    let worktree = std::path::Path::new(path);
    if !worktree.exists() {
        return;
    }
    // worktree 的父级是 <repo>/.chorus/worktrees，再上一级是 .chorus，再上是 repo
    if let Some(root) = worktree
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
    {
        let _ = std::process::Command::new("git")
            .arg("-C")
            .arg(root)
            .arg("worktree")
            .arg("remove")
            .arg("--force")
            .arg(worktree)
            .output();
    }
    if worktree.exists() {
        let _ = std::fs::remove_dir_all(worktree);
    }
}

/// 会话日志存储统计。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StorageStats {
    /// 会话日志文件数。
    pub sessions: usize,
    /// 会话日志总字节数。
    pub total_bytes: u64,
    /// 运行中会话数。
    pub live: usize,
    /// 可恢复（中断）会话数。
    pub interrupted: usize,
    /// 已退出会话数。
    pub exited: usize,
}

/// 会话摘要（供 `list` 与上层 API 使用）。
#[derive(Debug, Clone)]
pub struct SessionInfo {
    /// 会话 id。
    pub id: String,
    /// agent 适配器标识。
    pub agent: String,
    /// 工作区路径（字符串形式）。
    pub workspace: String,
    /// agent 进程 pid。
    pub pid: u32,
    /// 已退出时的退出码。
    pub exit_code: Option<i32>,
    /// 是否为 daemon 重启后发现的中断会话。
    pub interrupted: bool,
    /// 创建时间（unix ms）。
    pub created_ms: u64,
}

/// 会话后端：把「agent 进程」抽象出来，使 PTY 与 ACP 两种承载方式共用同一套会话逻辑。
///
/// - PTY 后端：交互式终端 CLI（claude / codex / 任意 shell）
/// - ACP 后端：stdio JSON-RPC agent（claude-acp），没有终端，输出是结构化消息
///
/// 抽象只覆盖会话内核真正用到的五个动作，避免为抽象而抽象。
pub trait AgentBackend: Send {
    /// 子进程 pid（ACP 与 PTY 都有真实进程）。
    fn pid(&self) -> u32;
    /// 非阻塞检查是否退出。
    fn try_wait(&mut self) -> Result<Option<i32>, chorus_host::HostError>;
    /// 写入用户输入（PTY 写终端；ACP 封装成 session/prompt）。
    fn write(&mut self, data: &[u8]) -> Result<(), chorus_host::HostError>;
    /// 调整尺寸（ACP 无视该调用）。
    fn resize(&mut self, rows: u16, cols: u16) -> Result<(), chorus_host::HostError>;
    /// 终止进程。
    fn terminate(&mut self, grace: Duration) -> Result<bool, chorus_host::HostError>;
    /// 取出输出通道（仅创建时调用一次）。
    fn take_output(&mut self) -> Option<std::sync::mpsc::Receiver<Vec<u8>>>;

    /// 取出待处理的工具权限请求（PTY 后端返回 None；ACP 等协议型后端才有）。
    fn take_permission(&mut self) -> Option<crate::acp::AcpPermissionRequest> {
        None
    }

    /// 回复权限请求（默认无操作）。
    fn reply_permission(
        &mut self,
        _request: &crate::acp::AcpPermissionRequest,
        _allow: bool,
    ) -> Result<(), chorus_host::HostError> {
        Ok(())
    }
}

impl AgentBackend for PtySession {
    fn pid(&self) -> u32 {
        PtySession::pid(self)
    }
    fn try_wait(&mut self) -> Result<Option<i32>, chorus_host::HostError> {
        PtySession::try_wait(self)
    }
    fn write(&mut self, data: &[u8]) -> Result<(), chorus_host::HostError> {
        PtySession::write(self, data)
    }
    fn resize(&mut self, rows: u16, cols: u16) -> Result<(), chorus_host::HostError> {
        PtySession::resize(self, rows, cols)
    }
    fn terminate(&mut self, grace: Duration) -> Result<bool, chorus_host::HostError> {
        PtySession::terminate(self, grace)
    }
    fn take_output(&mut self) -> Option<std::sync::mpsc::Receiver<Vec<u8>>> {
        PtySession::take_output(self)
    }
}

struct Session {
    id: String,
    agent: String,
    workspace: String,
    pty: Mutex<Box<dyn AgentBackend>>,
    subs: Mutex<Vec<Sender<EventRecord>>>,
    next_seq: AtomicU64,
    exit: Mutex<Option<i32>>,
    exit_cv: Condvar,
    /// PTY 读取线程是否已排空并结束（退出收尾压缩前要等它）。
    reader_done: std::sync::atomic::AtomicBool,
    /// 是否已有未处理的审批请求（避免同一提示重复发事件）。
    approval_pending: std::sync::atomic::AtomicBool,
    /// 创建时间（unix ms），用于 UI 展示会话年龄。
    created_ms: u64,
    /// 已写入日志的输出总字节数（用于判断 resolve 之后是否有新输出）。
    output_bytes: AtomicU64,
    /// 最近一次审批 resolve 时的输出字节位置（相同尾部不再重复触发）。
    approval_resolved_at_bytes: AtomicU64,
    /// 协议型后端的待回复权限请求（用户批准/拒绝后回写）。
    pending_permission: Mutex<Option<crate::acp::AcpPermissionRequest>>,
}

/// 会话快照：用于「日志压缩后」的 UI 恢复（元信息 + 最近输出）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSnapshot {
    /// 会话 id。
    pub id: String,
    /// agent 标识。
    pub agent: String,
    /// 工作区。
    pub workspace: String,
    /// pid。
    pub pid: u32,
    /// 退出码。
    pub exit_code: Option<i32>,
    /// 是否为 daemon 重启后发现的中断会话（可用 resume 恢复）。
    pub interrupted: bool,
    /// 终端行数（来自最近的 resize；默认 24）。
    pub rows: u16,
    /// 终端列数（来自最近的 resize；默认 80）。
    pub cols: u16,
    /// 已知最后事件序号。
    pub last_seq: u64,
    /// 日志是否已压缩（历史不完整）。
    pub truncated: bool,
    /// 最近输出（lossy，最多 `tail_bytes` 字节）。
    pub tail: String,
}

/// 管理多个 PTY 会话：负责事件落盘、广播与进程树回收。
pub struct SessionManager {
    log: Arc<EventLog>,
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    counter: AtomicU64,
    compact_at_bytes: u64,
    keep_bytes: u64,
    /// daemon 重启后发现的中断会话（id → agent/workspace）。
    interrupted: Mutex<std::collections::BTreeMap<String, (String, String)>>,
    /// 审批自动通过的工作区前缀（持久化到 `<data>/approval-policy.json`，读取线程共享）。
    approval_allow: Arc<Mutex<Vec<String>>>,
}

impl SessionManager {
    /// 以指定日志目录创建管理器。
    pub fn new(log_dir: impl AsRef<std::path::Path>) -> Result<Self, CoreError> {
        Self::with_compaction(
            log_dir,
            crate::log::DEFAULT_COMPACT_AT_BYTES,
            crate::log::DEFAULT_KEEP_BYTES,
        )
    }

    /// 自定义压缩阈值创建管理器（测试/调优用）。
    pub fn new_with_limits(
        log_dir: impl AsRef<std::path::Path>,
        compact_at_bytes: u64,
        keep_bytes: u64,
    ) -> Result<Self, CoreError> {
        Self::with_compaction(log_dir, compact_at_bytes, keep_bytes)
    }

    fn with_compaction(
        log_dir: impl AsRef<std::path::Path>,
        compact_at_bytes: u64,
        keep_bytes: u64,
    ) -> Result<Self, CoreError> {
        let log = Arc::new(EventLog::open(log_dir)?);
        // 后台定时 flush：避免「单条事件后长时间无写入」时缓冲一直不落盘（崩溃丢尾部）
        {
            let weak = Arc::downgrade(&log);
            let interval = std::time::Duration::from_millis(50);
            std::thread::spawn(move || {
                loop {
                    let Some(log) = weak.upgrade() else {
                        break;
                    };
                    let _ = log.flush_all();
                    drop(log);
                    std::thread::sleep(interval);
                }
            });
        }
        let manager = Self {
            log,
            sessions: Mutex::new(HashMap::new()),
            counter: AtomicU64::new(0),
            compact_at_bytes,
            keep_bytes,
            interrupted: Mutex::new(std::collections::BTreeMap::new()),
            approval_allow: Arc::new(Mutex::new(Vec::new())),
        };
        manager.load_approval_policy()?;
        manager.recover_interrupted()?;
        manager.cleanup_stale_resume_mappings();
        if let Ok(keep) = std::env::var("CHORUS_SESSION_RETENTION")
            .ok()
            .and_then(|value| value.parse::<usize>().ok())
            .ok_or(())
        {
            let _ = manager.prune_exited_sessions(keep);
        }
        Ok(manager)
    }

    /// 读 meta 里持久化的退出码。
    ///
    /// 这是「会话是否已正常退出」的**最可靠依据**：日志压缩会丢掉
    /// `SessionExited` 事件（高强度输出必然触发），只看日志会把已退出的会话
    /// 误判为「中断」（重启恢复）或「永远不会被回收」（prune）。
    fn persisted_exit_code(&self, session: &str) -> Option<i32> {
        let raw =
            std::fs::read_to_string(self.log.dir().join(format!("{session}.meta.json"))).ok()?;
        let value: serde_json::Value = serde_json::from_str(&raw).ok()?;
        value
            .get("exit_code")
            .and_then(|v| v.as_i64())
            .map(|v| v as i32)
    }

    /// 扫描已有日志：没有 SessionExited 的会话标记为 interrupted 并补写事件。
    fn recover_interrupted(&self) -> Result<(), CoreError> {
        let now = || {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0)
        };
        for id in self.log.session_ids() {
            {
                let sessions = self.sessions.lock().map_err(|_| CoreError::Poisoned)?;
                if sessions.contains_key(&id) {
                    continue;
                }
            }
            let records = match self.log.replay(&id, 0) {
                Ok(records) => records,
                Err(_) => continue,
            };
            if records
                .iter()
                .any(|record| matches!(record.event, Event::SessionExited { .. }))
            {
                continue;
            }
            // 日志压缩后 SessionExited 会丢失；meta 里有退出码就说明它正常结束过，
            // 不该被误标成「中断」（实测：已 exit=0 的会话重启后变成了 interrupted）。
            if self.persisted_exit_code(&id).is_some() {
                continue;
            }
            let already_interrupted = records
                .iter()
                .any(|record| matches!(record.event, Event::SessionInterrupted { .. }));
            let mut agent = String::from("unknown");
            let mut workspace = String::new();
            let mut last_seq = 0;
            for record in &records {
                last_seq = last_seq.max(record.seq);
                if let Event::SessionCreated { workspace: w, .. } = &record.event {
                    workspace = w.clone();
                }
                if let Event::AgentSpawned { agent: a, .. } = &record.event {
                    agent = a.clone();
                }
            }
            if !already_interrupted {
                let record = EventRecord {
                    seq: last_seq + 1,
                    ts_ms: now(),
                    event: Event::SessionInterrupted {
                        session: id.clone(),
                        reason: "daemon-restarted".into(),
                    },
                };
                self.log.append(&id, &record)?;
            }
            self.interrupted
                .lock()
                .map_err(|_| CoreError::Poisoned)?
                .insert(id, (agent, workspace));
        }
        Ok(())
    }

    /// 中断会话摘要（`pid=0`、`exit_code=None`、`interrupted=true`）。
    pub fn interrupted(&self) -> Result<Vec<SessionInfo>, CoreError> {
        let interrupted = self.interrupted.lock().map_err(|_| CoreError::Poisoned)?;
        Ok(interrupted
            .iter()
            .map(|(id, (agent, workspace))| SessionInfo {
                id: id.clone(),
                agent: agent.clone(),
                workspace: workspace.clone(),
                pid: 0,
                exit_code: None,
                interrupted: true,
                // 中断会话的创建时间来自 meta 文件；此处 0 表示未知，UI 会隐藏年龄
                created_ms: 0,
            })
            .collect())
    }

    /// 记录会话的 git worktree 路径（写入 meta，供 resume 复用与清理）。
    pub fn record_worktree(&self, id: &str, path: &str) {
        let meta_path = self.log.dir().join(format!("{id}.meta.json"));
        let Ok(raw) = std::fs::read_to_string(&meta_path) else {
            return;
        };
        let Ok(mut meta) = serde_json::from_str::<SessionMeta>(&raw) else {
            return;
        };
        meta.worktree = Some(path.to_string());
        if let Ok(updated) = serde_json::to_string_pretty(&meta) {
            let _ = std::fs::write(&meta_path, updated);
        }
    }

    /// 恢复一个中断会话：按创建时保存的 meta 重新 spawn，返回新会话 id。
    pub fn resume(&self, id: &str) -> Result<String, CoreError> {
        {
            let interrupted = self.interrupted.lock().map_err(|_| CoreError::Poisoned)?;
            if !interrupted.contains_key(id) {
                return Err(CoreError::NotFound(id.to_string()));
            }
        }
        // 幂等：同一中断会话已恢复过且恢复出的会话仍存活 → 直接返回既有会话
        let mapping_path = self.log.dir().join(format!("{id}.resumed"));
        if let Ok(existing) = std::fs::read_to_string(&mapping_path) {
            let existing = existing.trim();
            if !existing.is_empty() && self.get(existing).is_ok() {
                return Ok(existing.to_string());
            }
        }
        let meta_path = self.log.dir().join(format!("{id}.meta.json"));
        let raw =
            std::fs::read_to_string(&meta_path).map_err(|_| CoreError::NotFound(id.to_string()))?;
        let meta: SessionMeta =
            serde_json::from_str(&raw).map_err(|_| CoreError::NotFound(id.to_string()))?;
        let mut spec = PtySpawn::new(meta.program, meta.args);
        // worktree 会话：resume 时回到同一 worktree，保持改动上下文
        spec.cwd = match &meta.worktree {
            Some(path) if std::path::Path::new(path).exists() => Some(PathBuf::from(path)),
            _ => meta.cwd.map(PathBuf::from),
        };
        spec.rows = meta.rows;
        spec.cols = meta.cols;
        // ACP 会话必须用 ACP 后端重启：当成 PTY 启动会得到「running 但永远没有输出」的空会话。
        let new_id = if meta.protocol == "acp" {
            // 带上上次的 ACP 会话 id：能用 session/load 恢复对话上下文
            let session = crate::acp::AcpSession::spawn_resuming(
                &spec.program,
                &meta.workspace,
                meta.acp_session.as_deref(),
            )
            .map_err(CoreError::Host)?;
            let acp_id = session.acp_session_id().to_string();
            self.create_with_backend_full(
                Box::new(session),
                &spec,
                &meta.agent,
                &meta.workspace,
                "acp",
                Some(acp_id),
            )?
        } else {
            self.create(spec, &meta.agent, &meta.workspace)?
        };
        // 记录映射，供重复 resume 幂等返回
        let _ = std::fs::write(mapping_path, format!("{new_id}\n"));
        Ok(new_id)
    }

    /// 删除指向某会话的 `<old>.resumed` 映射（会话退出/终止后调用）。
    fn cleanup_resume_mappings(log_dir: &std::path::Path, target: &str) {
        let Ok(entries) = std::fs::read_dir(log_dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("resumed") {
                continue;
            }
            if let Ok(raw) = std::fs::read_to_string(&path) {
                if raw.trim() == target {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
    }

    /// 启动时清理无效映射：目标会话不存在或已正常退出。
    fn cleanup_stale_resume_mappings(&self) {
        let log_dir = self.log.dir();
        let Ok(entries) = std::fs::read_dir(log_dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("resumed") {
                continue;
            }
            let Ok(raw) = std::fs::read_to_string(&path) else {
                continue;
            };
            let target = raw.trim().to_string();
            if target.is_empty() {
                let _ = std::fs::remove_file(&path);
                continue;
            }
            let live = self
                .get(&target)
                .map(|session| session.id == target)
                .unwrap_or(false);
            let interrupted = self
                .interrupted
                .lock()
                .map(|map| map.contains_key(&target))
                .unwrap_or(false);
            if !live && !interrupted {
                // 目标已正常退出或日志不存在：映射失效
                let exited = self
                    .log
                    .replay(&target, 0)
                    .map(|records| {
                        records.is_empty()
                            || records
                                .iter()
                                .any(|r| matches!(r.event, Event::SessionExited { .. }))
                    })
                    .unwrap_or(true);
                if exited {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
    }

    /// 会话日志存储统计（用于 `storage` 命令与容量告警）。
    pub fn storage_stats(&self) -> Result<StorageStats, CoreError> {
        let mut stats = StorageStats::default();
        let interrupted = self.interrupted.lock().map_err(|_| CoreError::Poisoned)?;
        for id in self.log.session_ids() {
            stats.sessions += 1;
            if let Ok(meta) = std::fs::metadata(self.log.dir().join(format!("{id}.log"))) {
                stats.total_bytes += meta.len();
            }
            let running = self
                .get(&id)
                .ok()
                .and_then(|session| session.exit.lock().ok().map(|exit| exit.is_none()))
                .unwrap_or(false);
            if running {
                stats.live += 1;
            } else if interrupted.contains_key(&id) {
                stats.interrupted += 1;
            } else {
                stats.exited += 1;
            }
        }
        Ok(stats)
    }

    /// 清理已退出会话的日志/元数据，保留最近 `keep` 个（不触碰运行中与可恢复会话）。
    pub fn prune_exited_sessions(&self, keep: usize) -> Result<usize, CoreError> {
        let mut exited: Vec<(u64, String)> = Vec::new();
        let interrupted = self.interrupted.lock().map_err(|_| CoreError::Poisoned)?;
        for id in self.log.session_ids() {
            // 仅跳过仍在运行的会话；已退出的会话即使还在内存/列表中也可清理
            let running = self
                .get(&id)
                .ok()
                .and_then(|session| session.exit.lock().ok().map(|exit| exit.is_none()))
                .unwrap_or(false);
            if running || interrupted.contains_key(&id) {
                continue;
            }
            // 退出判定不能只看日志：日志压缩（4MiB 触发，只保留尾部 1MiB）
            // 会把 `SessionExited` 一起丢掉，导致高强度输出的会话**永远无法回收**、
            // 磁盘只增不减（实测 6 个会话全部 exit=0，prune 却 removed=0）。
            // 因此内存里的退出状态与 meta 里的 exit_code 都算依据。
            let exited_in_memory = self
                .get(&id)
                .ok()
                .and_then(|session| session.exit.lock().ok().map(|exit| exit.is_some()))
                .unwrap_or(false);
            let exited_in_meta =
                std::fs::read_to_string(self.log.dir().join(format!("{id}.meta.json")))
                    .ok()
                    .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
                    .map(|value| {
                        value
                            .get("exit_code")
                            .map(|v| !v.is_null())
                            .unwrap_or(false)
                    })
                    .unwrap_or(false);
            let exited_in_log = match self.log.replay(&id, 0) {
                Ok(records) => records
                    .iter()
                    .any(|record| matches!(record.event, Event::SessionExited { .. })),
                // 日志读不出来时不要因此把会话当成「没退出」而永久滞留
                Err(_) => true,
            };
            if !(exited_in_memory || exited_in_meta || exited_in_log) {
                continue;
            }
            let mtime_ms = std::fs::metadata(self.log.dir().join(format!("{id}.log")))
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|duration| duration.as_millis() as u64)
                .unwrap_or(0);
            exited.push((mtime_ms, id));
        }
        drop(interrupted);
        // 新的在前，删除超出 keep 的旧会话
        exited.sort_by_key(|entry| std::cmp::Reverse(entry.0));
        let mut removed_ids = Vec::new();
        for (_, id) in exited.into_iter().skip(keep) {
            let dir = self.log.dir();
            // 先读出 worktree 路径（随后 meta 会被删除），并回收目录避免磁盘泄漏
            let worktree = std::fs::read_to_string(dir.join(format!("{id}.meta.json")))
                .ok()
                .and_then(|raw| serde_json::from_str::<SessionMeta>(&raw).ok())
                .and_then(|meta| meta.worktree);
            if let Some(path) = worktree {
                remove_worktree(&path);
            }
            let _ = std::fs::remove_file(dir.join(format!("{id}.log")));
            let _ = std::fs::remove_file(dir.join(format!("{id}.meta.json")));
            let _ = std::fs::remove_file(dir.join(format!("{id}.resumed")));
            removed_ids.push(id);
        }
        if !removed_ids.is_empty() {
            // 同时从内存会话表中移除，避免 list/snapshot 继续看到已被清理的会话
            let mut sessions = self.sessions.lock().map_err(|_| CoreError::Poisoned)?;
            sessions.retain(|id, _| !removed_ids.contains(id));
        }
        Ok(removed_ids.len())
    }

    /// 事件日志句柄。
    pub fn log(&self) -> &EventLog {
        &self.log
    }

    /// 启动一个新会话，返回会话 id。
    pub fn create(
        &self,
        spec: PtySpawn,
        agent: &str,
        workspace: &str,
    ) -> Result<String, CoreError> {
        let pty = PtySession::spawn(&spec).map_err(|err| {
            // portable-pty 会把整条 PATH 与每个失败候选拼进错误信息（几十个目录），
            // 用户根本读不出重点。这里收敛成一句可操作的提示。
            let raw = err.to_string();
            if raw.contains("Unable to spawn") || raw.contains("viable candidates") {
                CoreError::Host(chorus_host::HostError::Io(format!(
                    "无法启动 `{}`：可执行文件不在 PATH 中。\n\
                     请先安装它，或用 `chorus-cli agents` 检查是否被识别；\
                     也可以直接传绝对路径作为 --program。",
                    spec.program
                )))
            } else {
                CoreError::Host(err)
            }
        })?;
        self.create_with_backend(Box::new(pty), &spec, agent, workspace)
    }

    /// 用 PTY 后端创建会话（等价于 `create_with_backend_protocol(.., "cli")`）。
    ///
    /// **契约**：任何非 PTY 的承载方式（ACP 等）都必须走
    /// [`Self::create_with_backend_protocol`] 并显式传入协议名。
    /// 协议会写入 `<id>.meta.json`，`resume` 依赖它选择正确后端 ——
    /// 漏传会导致会话恢复后变成「running 但无输出」的空会话（曾发生两次）。
    pub fn create_with_backend(
        &self,
        pty: Box<dyn AgentBackend>,
        spec: &PtySpawn,
        agent: &str,
        workspace: &str,
    ) -> Result<String, CoreError> {
        self.create_with_backend_protocol(pty, spec, agent, workspace, "cli")
    }

    /// 同 [`Self::create_with_backend`]，但显式指定承载协议（用于 ACP 等）。
    pub fn create_with_backend_protocol(
        &self,
        pty: Box<dyn AgentBackend>,
        spec: &PtySpawn,
        agent: &str,
        workspace: &str,
        protocol: &str,
    ) -> Result<String, CoreError> {
        self.create_with_backend_full(pty, spec, agent, workspace, protocol, None)
    }

    /// 完整版：额外记录 ACP 会话 id（供 resume 用 `session/load` 恢复上下文）。
    pub fn create_with_backend_full(
        &self,
        mut pty: Box<dyn AgentBackend>,
        spec: &PtySpawn,
        agent: &str,
        workspace: &str,
        protocol: &str,
        acp_session_id: Option<String>,
    ) -> Result<String, CoreError> {
        let pid = pty.pid();
        let output = pty
            .take_output()
            .ok_or_else(|| CoreError::Host(HostError::Io("输出通道已被取走".into())))?;

        let id = new_session_id(self.counter.fetch_add(1, Ordering::SeqCst));
        let meta = SessionMeta {
            exit_code: None,
            program: spec.program.clone(),
            args: spec.args.clone(),
            agent: agent.to_string(),
            workspace: workspace.to_string(),
            cwd: spec
                .cwd
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned()),
            rows: spec.rows,
            cols: spec.cols,
            worktree: None,
            protocol: protocol.to_string(),
            acp_session: acp_session_id,
        };
        if let Ok(raw) = serde_json::to_string_pretty(&meta) {
            let _ = std::fs::write(self.log.dir().join(format!("{id}.meta.json")), raw);
        }
        let session = Arc::new(Session {
            id: id.clone(),
            agent: agent.to_string(),
            workspace: workspace.to_string(),
            pty: Mutex::new(pty),
            subs: Mutex::new(Vec::new()),
            next_seq: AtomicU64::new(0),
            exit: Mutex::new(None),
            exit_cv: Condvar::new(),
            reader_done: std::sync::atomic::AtomicBool::new(false),
            approval_pending: std::sync::atomic::AtomicBool::new(false),
            created_ms: now_ms(),
            output_bytes: AtomicU64::new(0),
            approval_resolved_at_bytes: AtomicU64::new(0),
            pending_permission: Mutex::new(None),
        });

        emit(
            &self.log,
            &session,
            Event::SessionCreated {
                session: id.clone(),
                host: "local".into(),
                workspace: workspace.to_string(),
            },
            true,
        )?;
        emit(
            &self.log,
            &session,
            Event::AgentSpawned {
                session: id.clone(),
                agent: agent.to_string(),
                pid,
            },
            true,
        )?;
        self.sessions
            .lock()
            .map_err(|_| CoreError::Poisoned)?
            .insert(id.clone(), Arc::clone(&session));

        // 读取 PTY 输出 → 事件
        let reader_policy = Arc::clone(&self.approval_allow);
        let reader_workspace = workspace.to_string();
        let reader_session = Arc::clone(&session);
        let reader_log = Arc::clone(&self.log);
        let compact_at = self.compact_at_bytes;
        let keep_bytes = self.keep_bytes;
        std::thread::spawn(move || {
            let mut chunks: u64 = 0;
            let mut detected_tail = String::new();
            loop {
                let chunk = match output.recv_timeout(Duration::from_millis(200)) {
                    Ok(chunk) => chunk,
                    // 空闲（超过 200ms 无输出）必须继续等，不能退出：
                    // 否则会话在空闲后既丢输出也丢输入回显（回归测试 input_after_idle）。
                    // 空闲时顺便扫描审批提示（覆盖只有一行提示的低吞吐场景）。
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                        if detect_and_emit_approval(
                            &reader_log,
                            &reader_session,
                            &detected_tail,
                            &reader_policy,
                            &reader_workspace,
                        )
                        .is_err()
                        {
                            reader_session
                                .reader_done
                                .store(true, std::sync::atomic::Ordering::SeqCst);
                            return;
                        }
                        continue;
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                };
                if chunk.is_empty() {
                    continue;
                }
                // 把 PTY 大块输出切成 ≤32 KiB 的事件：避免单条事件过大导致
                // 压缩无法生效（keep_bytes 小于单块时日志仍会很大），也便于断点续传粒度。
                for slice in chunk.chunks(32 * 1024) {
                    if emit(
                        &reader_log,
                        &reader_session,
                        Event::PtyChunk {
                            seq: 0, // 由 emit 用真实序号重写
                            data: ByteBuf::from(slice.to_vec()),
                        },
                        false,
                    )
                    .is_err()
                    {
                        // 写日志失败时读取线程退出：记录错误，便于定位（否则只表现为事件缺失）
                        eprintln!("reader: emit PtyChunk failed for {}", reader_session.id);
                        reader_session
                            .reader_done
                            .store(true, std::sync::atomic::Ordering::SeqCst);
                        return;
                    }
                    reader_session
                        .output_bytes
                        .fetch_add(slice.len() as u64, std::sync::atomic::Ordering::SeqCst);
                    detected_tail.push_str(&String::from_utf8_lossy(slice));
                    if detected_tail.len() > 4 * 1024 {
                        let cut = detected_tail.len() - 4 * 1024;
                        detected_tail.drain(..cut);
                    }
                    chunks += 1;
                }
                // 通用审批/信任提示探测：每 8 个分片扫描一次尾部（高吞吐时避免逐块开销），
                // 空闲时（超时分支）也会扫描一次，保证单行提示也能被捕获。
                if chunks % 8 == 0
                    && detect_and_emit_approval(
                        &reader_log,
                        &reader_session,
                        &detected_tail,
                        &reader_policy,
                        &reader_workspace,
                    )
                    .is_err()
                {
                    reader_session
                        .reader_done
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                    return;
                }
                // 每 32 个分片检查一次日志体积，超阈值就压缩（保留尾部）
                // 分片大小取决于 PTY 读取，256 在高吞吐短会话里可能一次都不触发
                if chunks % 32 == 0
                    && let Ok(size) = reader_log.file_size(&reader_session.id)
                    && size > compact_at
                {
                    let _ = reader_log.compact(&reader_session.id, keep_bytes);
                }
            }
            // 读取线程结束时输出已全部写盘：在这里做收尾压缩最准确（不会与追加并发）
            let _ = reader_log.compact(&reader_session.id, keep_bytes);
            reader_session
                .reader_done
                .store(true, std::sync::atomic::Ordering::SeqCst);
        });

        // 监控进程退出 → SessionExited 事件
        let monitor_session = Arc::clone(&session);
        let monitor_log = Arc::clone(&self.log);
        let monitor_compact_at = self.compact_at_bytes;
        let monitor_keep_bytes = self.keep_bytes;
        let monitor_log_dir = self.log.dir().to_path_buf();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_millis(30));
                // 协议型后端（ACP）的工具权限请求：转成统一审批事件，
                // 并记下待回复的请求，等用户批准/拒绝后回写。
                {
                    let mut guard = match monitor_session.pty.lock() {
                        Ok(p) => p,
                        Err(_) => return,
                    };
                    if let Some(request) = guard.take_permission() {
                        let reason =
                            format!("{} 请求执行工具: {}", monitor_session.agent, request.title);
                        // 带上 diff 摘要：审批写文件时必须能看出「会改什么」，
                        // 只给路径等于让人盲签。
                        let detail = if request.diffs.is_empty() {
                            format!("tool={} id={}", request.tool, request.rpc_id)
                        } else {
                            let summaries: Vec<String> =
                                request.diffs.iter().map(|diff| diff.summary()).collect();
                            // 附带改动预览（每处最多 12 行）：审批一个写操作时
                            // 光看「改了 3 行」仍然不够，要看得到改的是什么。
                            let previews: Vec<String> = request
                                .diffs
                                .iter()
                                .map(|diff| diff.preview(12))
                                .filter(|text| !text.is_empty())
                                .collect();
                            let mut detail = summaries.join("；");
                            if !previews.is_empty() {
                                detail.push('\n');
                                detail.push_str(&previews.join("\n"));
                            }
                            detail.push_str(&format!(
                                "\ntool={} id={}",
                                request.tool, request.rpc_id
                            ));
                            detail
                        };
                        let record = emit(
                            &monitor_log,
                            &monitor_session,
                            Event::ApprovalRequested {
                                session: monitor_session.id.clone(),
                                reason,
                                detail,
                            },
                            true,
                        );
                        if record.is_ok()
                            && let Ok(mut slot) = monitor_session.pending_permission.lock()
                        {
                            *slot = Some(request);
                        }
                    }
                }
                let exited = {
                    let mut pty = match monitor_session.pty.lock() {
                        Ok(p) => p,
                        Err(_) => return,
                    };
                    match pty.try_wait() {
                        Ok(Some(code)) => Some(code),
                        Ok(None) => None,
                        Err(_) => return,
                    }
                };
                if let Some(code) = exited {
                    // 等读取线程排空剩余输出（正常会在 EOF 后自行完成收尾压缩）；
                    // 若 PTY 被子进程占用导致迟迟不结束，则短暂等待后由监控侧兜底压缩
                    let drain_deadline = Instant::now() + Duration::from_millis(500);
                    while !monitor_session
                        .reader_done
                        .load(std::sync::atomic::Ordering::SeqCst)
                        && Instant::now() < drain_deadline
                    {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    // 退出时无条件压缩一次：保证会话结束后日志只保留尾部，
                    // 不依赖「最后一批分片是否刚好越过阈值」。
                    let _ = monitor_log.compact(&monitor_session.id, monitor_keep_bytes);
                    let _ = monitor_compact_at;
                    let _ = emit(
                        &monitor_log,
                        &monitor_session,
                        Event::SessionExited {
                            session: monitor_session.id.clone(),
                            code,
                        },
                        true,
                    );
                    if let Ok(mut slot) = monitor_session.exit.lock() {
                        *slot = Some(code);
                    }
                    // 把退出码写进 meta：日志压缩会丢掉 SessionExited，
                    // 没有这个字段 `prune` 就永远认定会话「没退出」（实测踩到）。
                    let meta_path =
                        monitor_log_dir.join(format!("{}.meta.json", monitor_session.id));
                    if let Ok(raw) = std::fs::read_to_string(&meta_path)
                        && let Ok(mut value) = serde_json::from_str::<serde_json::Value>(&raw)
                    {
                        value["exit_code"] = serde_json::json!(code);
                        if let Ok(text) = serde_json::to_string_pretty(&value) {
                            let _ = std::fs::write(&meta_path, text);
                        }
                    }
                    monitor_session.exit_cv.notify_all();
                    Self::cleanup_resume_mappings(&monitor_log_dir, &monitor_session.id);
                    return;
                }
            }
        });

        Ok(id)
    }

    /// 订阅会话事件：返回（历史回放，实时通道）。
    ///
    /// 为了保证不丢事件，先注册实时通道再回放，因此 `replay` 与 `rx` 之间可能有少量重复，
    /// 客户端按 `seq` 去重即可。
    pub fn subscribe(
        &self,
        id: &str,
        from_seq: u64,
    ) -> Result<(Vec<EventRecord>, Receiver<EventRecord>), CoreError> {
        // 冷会话（daemon 重启后仅存在于日志里）：只回放，实时通道立即关闭
        let Some(session) = self
            .sessions
            .lock()
            .map_err(|_| CoreError::Poisoned)?
            .get(id)
            .cloned()
        else {
            let replay = self.log.replay(id, from_seq)?;
            let (_tx, rx) = channel();
            return Ok((replay, rx));
        };

        let (tx, rx) = channel();
        session
            .subs
            .lock()
            .map_err(|_| CoreError::Poisoned)?
            .push(tx);
        let replay = self.log.replay(id, from_seq)?;
        Ok((replay, rx))
    }

    /// 订阅不存在的会话时是否应返回空回放（由日志决定）。
    /// 向会话写入输入。
    pub fn write(&self, id: &str, data: &[u8]) -> Result<(), CoreError> {
        let session = self.get(id)?;
        session
            .pty
            .lock()
            .map_err(|_| CoreError::Poisoned)?
            .write(data)?;
        Ok(())
    }

    fn policy_path(&self) -> std::path::PathBuf {
        self.log.dir().join("approval-policy.json")
    }

    fn load_approval_policy(&self) -> Result<(), CoreError> {
        let raw = match std::fs::read_to_string(self.policy_path()) {
            Ok(raw) => raw,
            Err(_) => return Ok(()),
        };
        if let Ok(patterns) = serde_json::from_str::<Vec<String>>(&raw) {
            *self
                .approval_allow
                .lock()
                .map_err(|_| CoreError::Poisoned)? = patterns;
        }
        Ok(())
    }

    fn policy_audit_path(&self) -> std::path::PathBuf {
        self.log.dir().join("approval-policy.log")
    }

    fn append_policy_audit(&self, action: &str, workspace: &str) -> Result<(), CoreError> {
        let ts_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let line = serde_json::json!({
            "ts_ms": ts_ms,
            "action": action,
            "workspace": workspace,
        })
        .to_string();
        crate::audit::append_line(&self.policy_audit_path(), &line)
            .map_err(|_| CoreError::NotFound("write policy audit".into()))?;
        Ok(())
    }

    /// 审批策略变更历史（JSONL 原文行）。
    pub fn approval_policy_history(&self) -> Vec<String> {
        crate::audit::read_lines(&self.policy_audit_path())
    }

    fn save_approval_policy(&self) -> Result<(), CoreError> {
        let patterns = self
            .approval_allow
            .lock()
            .map_err(|_| CoreError::Poisoned)?
            .clone();
        let raw = serde_json::to_string_pretty(&patterns)
            .map_err(|_| CoreError::NotFound("serialize policy".into()))?;
        std::fs::write(self.policy_path(), raw)
            .map_err(|_| CoreError::NotFound("write policy".into()))
    }

    /// 允许自动通过某工作区前缀下的审批（空串表示所有工作区）。
    pub fn allow_approvals_for(&self, workspace_prefix: &str) -> Result<(), CoreError> {
        let mut patterns = self
            .approval_allow
            .lock()
            .map_err(|_| CoreError::Poisoned)?;
        if !patterns.iter().any(|item| item == workspace_prefix) {
            patterns.push(workspace_prefix.to_string());
        }
        drop(patterns);
        self.save_approval_policy()?;
        self.append_policy_audit("allow", workspace_prefix)
    }

    /// 移除自动通过规则。
    pub fn deny_approvals_for(&self, workspace_prefix: &str) -> Result<bool, CoreError> {
        let removed = {
            let mut patterns = self
                .approval_allow
                .lock()
                .map_err(|_| CoreError::Poisoned)?;
            patterns
                .iter()
                .position(|item| item == workspace_prefix)
                .map(|index| {
                    patterns.remove(index);
                })
                .is_some()
        };
        self.save_approval_policy()?;
        if removed {
            self.append_policy_audit("deny", workspace_prefix)?;
        }
        Ok(removed)
    }

    /// 某工作区是否命中自动通过规则（空规则串匹配任意工作区）。
    pub fn approvals_auto_allowed(&self, workspace: &str) -> bool {
        let Ok(patterns) = self.approval_allow.lock() else {
            return false;
        };
        patterns
            .iter()
            .any(|prefix| prefix.is_empty() || workspace.starts_with(prefix))
    }

    /// 当前自动通过规则。
    pub fn approval_policy(&self) -> Result<Vec<String>, CoreError> {
        Ok(self
            .approval_allow
            .lock()
            .map_err(|_| CoreError::Poisoned)?
            .clone())
    }

    /// 记录一次 agent 工具调用（供适配器/上层注入）。
    pub fn emit_tool_call(
        &self,
        id: &str,
        tool: &str,
        args: &[u8],
    ) -> Result<EventRecord, CoreError> {
        let session = self.get(id)?;
        emit(
            &self.log,
            &session,
            Event::ToolCall {
                session: id.to_string(),
                tool: tool.to_string(),
                args: ByteBuf::from(args.to_vec()),
            },
            false,
        )
    }

    /// 记录一次审批请求。
    pub fn emit_approval_request(&self, id: &str, reason: &str) -> Result<EventRecord, CoreError> {
        let session = self.get(id)?;
        emit(
            &self.log,
            &session,
            Event::ApprovalRequested {
                session: id.to_string(),
                reason: reason.to_string(),
                detail: String::new(),
            },
            true,
        )
    }

    /// 记录审批结论。
    pub fn emit_approval_resolved(
        &self,
        id: &str,
        approved: bool,
    ) -> Result<EventRecord, CoreError> {
        let session = self.get(id)?;
        // 协议型后端（ACP）：把结论回写给 agent，否则它会一直等在那里。
        // 这一步必须在发事件之前做 —— 用户看到「已批准」就应代表 agent 已收到结论。
        if let Ok(mut slot) = session.pending_permission.lock()
            && let Some(request) = slot.take()
            && let Ok(mut backend) = session.pty.lock()
            && let Err(err) = backend.reply_permission(&request, approved)
        {
            eprintln!("reply_permission failed for {}: {err}", session.id);
        }
        session
            .approval_pending
            .store(false, std::sync::atomic::Ordering::SeqCst);
        session.approval_resolved_at_bytes.store(
            session
                .output_bytes
                .load(std::sync::atomic::Ordering::SeqCst),
            std::sync::atomic::Ordering::SeqCst,
        );
        emit(
            &self.log,
            &session,
            Event::ApprovalResolved {
                session: id.to_string(),
                approved,
            },
            true,
        )
    }

    /// 调整 PTY 尺寸。
    pub fn resize(&self, id: &str, rows: u16, cols: u16) -> Result<(), CoreError> {
        let session = self.get(id)?;
        session
            .pty
            .lock()
            .map_err(|_| CoreError::Poisoned)?
            .resize(rows, cols)?;
        emit(
            &self.log,
            &session,
            Event::SessionResized {
                session: id.to_string(),
                rows,
                cols,
            },
            false,
        )?;
        Ok(())
    }

    /// 终止会话（回收整棵进程树）。
    pub fn terminate(&self, id: &str) -> Result<(), CoreError> {
        let session = self.get(id)?;
        session
            .pty
            .lock()
            .map_err(|_| CoreError::Poisoned)?
            .terminate(Duration::from_millis(500))?;
        Ok(())
    }

    /// 会话快照：元信息 + 最近输出（压缩后也能让 UI 一次性恢复）。
    pub fn snapshot(&self, id: &str, tail_bytes: usize) -> Result<SessionSnapshot, CoreError> {
        let records = self.log.replay(id, 0)?;
        let info = self.list()?.into_iter().find(|session| session.id == id);
        if records.is_empty() && info.is_none() {
            return Err(CoreError::NotFound(id.to_string()));
        }

        let mut agent = info.as_ref().map(|s| s.agent.clone()).unwrap_or_default();
        let mut workspace = info
            .as_ref()
            .map(|s| s.workspace.clone())
            .unwrap_or_default();
        let mut pid = info.as_ref().map(|s| s.pid).unwrap_or(0);
        let mut truncated = false;
        let mut rows = 24u16;
        let mut cols = 80u16;
        for record in &records {
            match &record.event {
                Event::SessionResized {
                    rows: r, cols: c, ..
                } => {
                    rows = *r;
                    cols = *c;
                }
                Event::SessionCreated { workspace: ws, .. } => workspace = ws.clone(),
                Event::AgentSpawned {
                    agent: a, pid: p, ..
                } => {
                    agent = a.clone();
                    pid = *p;
                }
                Event::LogTruncated { .. } => truncated = true,
                _ => {}
            }
        }

        let mut all = Vec::new();
        for record in &records {
            if let Event::PtyChunk { data, .. } = &record.event {
                all.extend_from_slice(data);
            }
        }
        let start = all.len().saturating_sub(tail_bytes);
        Ok(SessionSnapshot {
            id: id.to_string(),
            agent,
            workspace,
            pid,
            exit_code: info.as_ref().and_then(|s| s.exit_code),
            interrupted: info.as_ref().map(|s| s.interrupted).unwrap_or(false),
            rows,
            cols,
            last_seq: records.last().map(|r| r.seq).unwrap_or(0),
            truncated,
            tail: String::from_utf8_lossy(&all[start..]).into_owned(),
        })
    }

    /// 等待会话退出，返回退出码。
    pub fn wait_exit(&self, id: &str, timeout: Duration) -> Result<Option<i32>, CoreError> {
        let session = self.get(id)?;
        let deadline = Instant::now() + timeout;
        let mut slot = session.exit.lock().map_err(|_| CoreError::Poisoned)?;
        loop {
            if let Some(code) = *slot {
                return Ok(Some(code));
            }
            let now = Instant::now();
            if now >= deadline {
                return Ok(None);
            }
            let (guard, _) = session
                .exit_cv
                .wait_timeout(slot, deadline - now)
                .map_err(|_| CoreError::Poisoned)?;
            slot = guard;
        }
    }

    /// 列出全部会话。
    /// 该会话是否有待处理审批（读线程写入的原子标记）。
    pub fn approval_pending(&self, id: &str) -> Result<bool, CoreError> {
        let sessions = self.sessions.lock().map_err(|_| CoreError::Poisoned)?;
        let Some(session) = sessions.get(id) else {
            return Err(CoreError::NotFound(id.to_string()));
        };
        Ok(session
            .approval_pending
            .load(std::sync::atomic::Ordering::Relaxed))
    }

    pub fn list(&self) -> Result<Vec<SessionInfo>, CoreError> {
        let sessions = self.sessions.lock().map_err(|_| CoreError::Poisoned)?;
        let mut out = Vec::new();
        for session in sessions.values() {
            let exit_code = *session.exit.lock().map_err(|_| CoreError::Poisoned)?;
            let pid = session.pty.lock().map_err(|_| CoreError::Poisoned)?.pid();
            out.push(SessionInfo {
                id: session.id.clone(),
                agent: session.agent.clone(),
                workspace: session.workspace.clone(),
                pid,
                exit_code,
                interrupted: false,
                created_ms: session.created_ms,
            });
        }
        out.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(out)
    }

    /// 轻量查询：会话当前事件序号（纯内存，不读日志），用于健康信息缓存失效判断。
    pub fn current_seq(&self, id: &str) -> Option<u64> {
        self.sessions
            .lock()
            .ok()?
            .get(id)
            .map(|session| session.next_seq.load(Ordering::SeqCst))
    }

    fn get(&self, id: &str) -> Result<Arc<Session>, CoreError> {
        self.sessions
            .lock()
            .map_err(|_| CoreError::Poisoned)?
            .get(id)
            .cloned()
            .ok_or_else(|| CoreError::NotFound(id.to_string()))
    }
}

impl Drop for SessionManager {
    fn drop(&mut self) {
        if let Ok(sessions) = self.sessions.lock() {
            for session in sessions.values() {
                if let Ok(mut pty) = session.pty.lock() {
                    let _ = pty.terminate(Duration::from_millis(200));
                }
            }
        }
    }
}

fn new_session_id(counter: u64) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    format!("s{nanos:x}{counter:x}")
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 追加事件并广播；`durable=true` 时先 flush+fsync 再广播，
/// 保证订阅者收到的事件（如 SessionExited）已经落盘。
/// 去掉常见 ANSI 转义序列（CSI / OSC），避免控制码把提示词切断。
fn strip_ansi(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != 0x1b {
            let start = index;
            while index < bytes.len() && bytes[index] != 0x1b {
                index += 1;
            }
            out.push_str(&String::from_utf8_lossy(&bytes[start..index]));
            continue;
        }
        index += 1;
        if index >= bytes.len() {
            break;
        }
        match bytes[index] {
            b'[' => {
                index += 1;
                while index < bytes.len() && !(0x40..=0x7e).contains(&bytes[index]) {
                    index += 1;
                }
                index += 1;
            }
            b']' => {
                index += 1;
                while index < bytes.len() && bytes[index] != 0x07 && bytes[index] != 0x1b {
                    index += 1;
                }
                if index < bytes.len() {
                    index += 1;
                }
            }
            _ => index += 1,
        }
    }
    out
}

/// 扫描尾部并（必要时）写一次 ApprovalRequested；命中白名单则立即 auto-approve。
fn detect_and_emit_approval(
    log: &EventLog,
    session: &Session,
    tail: &str,
    policy: &Mutex<Vec<String>>,
    workspace: &str,
) -> Result<(), CoreError> {
    if session
        .approval_pending
        .load(std::sync::atomic::Ordering::SeqCst)
    {
        return Ok(());
    }
    // resolve 之后没有新输出时，不再对同一尾部重复触发
    let output_bytes = session
        .output_bytes
        .load(std::sync::atomic::Ordering::SeqCst);
    let resolved_at = session
        .approval_resolved_at_bytes
        .load(std::sync::atomic::Ordering::SeqCst);
    if output_bytes <= resolved_at {
        return Ok(());
    }
    let Some(reason) = detect_approval_hint(tail) else {
        return Ok(());
    };
    let detail = approval_detail(tail);
    session
        .approval_pending
        .store(true, std::sync::atomic::Ordering::SeqCst);
    emit(
        log,
        session,
        Event::ApprovalRequested {
            session: session.id.clone(),
            reason,
            detail,
        },
        true,
    )?;
    let auto_allowed = policy
        .lock()
        .map(|patterns| {
            patterns
                .iter()
                .any(|prefix| prefix.is_empty() || workspace.starts_with(prefix))
        })
        .unwrap_or(false);
    if auto_allowed {
        session
            .approval_pending
            .store(false, std::sync::atomic::Ordering::SeqCst);
        session.approval_resolved_at_bytes.store(
            session
                .output_bytes
                .load(std::sync::atomic::Ordering::SeqCst),
            std::sync::atomic::Ordering::SeqCst,
        );
        session.approval_resolved_at_bytes.store(
            session
                .output_bytes
                .load(std::sync::atomic::Ordering::SeqCst),
            std::sync::atomic::Ordering::SeqCst,
        );
        emit(
            log,
            session,
            Event::ApprovalResolved {
                session: session.id.clone(),
                approved: true,
            },
            true,
        )?;
    }
    Ok(())
}

/// 通用审批/信任提示探测（大小写不敏感，去空白与 ANSI 控制码）。
fn detect_approval_hint(text: &str) -> Option<String> {
    let plain = strip_ansi(text);
    let lowered: String = plain
        .chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect();
    let patterns: [(&str, &str); 6] = [
        ("doyoutrustthefiles", "agent 询问是否信任目录"),
        ("trustthisfolder", "agent 询问是否信任目录"),
        ("requiresapproval", "agent 请求审批"),
        ("需要审批", "agent 请求审批"),
        ("selectloginmethod", "agent 需要登录"),
        ("signinwith", "agent 需要登录"),
    ];
    patterns
        .iter()
        .find(|(needle, _)| lowered.contains(needle))
        .map(|(_, reason)| (*reason).to_string())
}

/// 提取触发审批的上下文片段（最后一条非空输出行，最多 200 字符）。
fn approval_detail(text: &str) -> String {
    let plain = strip_ansi(text);
    let line = plain
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    let mut detail: String = line.chars().take(200).collect();
    if detail.is_empty() {
        return detail;
    }
    // 压平多余空白，便于状态栏/卡片单行展示
    while let Some(position) = detail.find("  ") {
        detail.replace_range(position..position + 2, " ");
    }
    detail
}

fn emit(
    log: &EventLog,
    session: &Session,
    event: Event,
    durable: bool,
) -> Result<EventRecord, CoreError> {
    let seq = session.next_seq.fetch_add(1, Ordering::SeqCst) + 1;
    // PtyChunk 内部的 seq 必须与记录序号一致
    let event = match event {
        Event::PtyChunk { data, .. } => Event::PtyChunk { seq, data },
        other => other,
    };
    let record = EventRecord {
        seq,
        ts_ms: now_ms(),
        event,
    };
    log.append(&session.id, &record)?;
    if durable {
        log.sync_session(&session.id)?;
    }
    let subs = session.subs.lock().map_err(|_| CoreError::Poisoned)?;
    for tx in subs.iter() {
        let _ = tx.send(record.clone());
    }
    Ok(record)
}

#[cfg(test)]
mod meta_tests {
    use super::*;

    #[test]
    fn meta_without_protocol_defaults_to_cli() {
        // 旧版本写入的 meta.json 没有 protocol 字段，反序列化必须回落到 cli
        let raw = r#"{"program":"sh","args":[],"agent":"shell","workspace":"/tmp",
                      "cwd":null,"rows":24,"cols":80}"#;
        let meta: SessionMeta = serde_json::from_str(raw).expect("兼容旧 meta");
        assert_eq!(meta.protocol, "cli", "旧数据应回落为 cli");
    }

    #[test]
    fn meta_roundtrips_acp_protocol() {
        let raw = r#"{"program":"claude-agent-acp","args":[],"agent":"claude-acp",
                      "workspace":"/tmp","cwd":null,"rows":24,"cols":80,"protocol":"acp"}"#;
        let meta: SessionMeta = serde_json::from_str(raw).expect("解析 acp meta");
        assert_eq!(meta.protocol, "acp");
    }
}
