//! TUI 状态与渲染（与终端后端解耦，便于用 `TestBackend` 做快照测试）。

use std::cell::{Cell, RefCell};

use chorus_client::{DaemonClient, SessionRow};
use chorus_plugins_official::agents::{AgentAdapter, ClaudeCode};
use chorus_proto::{Event, EventRecord};
use chorus_term::Emulator;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, Borders, List, ListItem, Paragraph, Wrap},
};

/// 输出保留上限（字节），避免长会话吃满内存。
const MAX_OUTPUT: usize = 64 * 1024;

/// 输入行当前服务的目标。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InputTarget {
    /// 当前会话。
    #[default]
    Session,
    /// 配对：输入对端公钥。
    PairingPeer,
    /// 配对：输入对端密文文件路径。
    PairingSealed,
    /// 跨会话全局搜索。
    GlobalSearch,
    /// 输出区搜索。
    Search,
}

/// 插件面板一行。
#[derive(Debug, Clone, Default)]
pub struct PluginRow {
    /// 插件 id（manifest）。
    pub id: String,
    /// native / wasm。
    pub kind: String,
    /// ready / error。
    pub status: String,
}

/// 审批策略面板状态。
#[derive(Debug, Clone)]
pub struct PolicyPanel {
    /// 当前规则（工作区前缀）。
    pub rules: Vec<String>,
    /// 选中项。
    pub selected: usize,
    /// 提示信息。
    pub message: String,
    /// 最近变更（已格式化的行，旧的在前）。
    pub history: Vec<String>,
}

/// 把统一审计条目格式化为 `source action detail`。
pub fn format_audit_entry(entry: &serde_json::Value) -> String {
    format!(
        "{}  {}  {}",
        entry["source"].as_str().unwrap_or("?"),
        entry["action"].as_str().unwrap_or("?"),
        entry["detail"].as_str().unwrap_or("")
    )
}

/// 审计行配色：通过/放行绿色，拒绝/失败红色，变更/轮换黄色，其余默认。
pub fn audit_line_style(line: &str) -> Style {
    let lower = line.to_lowercase();
    let tokens: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric() && !('\u{4e00}'..='\u{9fff}').contains(&c))
        .filter(|token| !token.is_empty())
        .collect();
    let has = |needles: &[&str]| {
        needles.iter().any(|needle| {
            tokens.iter().any(|token| token == needle)
                || lower.contains(needle) && !needle.is_ascii()
        })
    };
    if has(&["deny", "denied", "reject", "fail", "error", "拒绝", "失败"]) {
        Style::default().fg(Color::Red)
    } else if has(&[
        "approve", "approved", "allow", "ok", "success", "通过", "成功",
    ]) {
        Style::default().fg(Color::Green)
    } else if has(&["rotate", "change", "warn", "轮换", "变更"]) {
        Style::default().fg(Color::Yellow)
    } else {
        Style::default()
    }
}

/// 把审计 JSONL 行格式化为 `action workspace`（解析失败时原样返回）。
pub fn format_policy_history(line: &str) -> String {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
        return line.to_string();
    };
    let action = value["action"].as_str().unwrap_or("?");
    let workspace = value["workspace"].as_str().unwrap_or("?");
    let ts = value["ts_ms"].as_u64().unwrap_or(0) % 100_000;
    format!("{action} {workspace} · t={ts}")
}

/// 统一审计面板状态。
#[derive(Debug, Clone)]
pub struct AuditPanel {
    /// 已格式化的审计行（新的在前）。
    pub lines: Vec<String>,
    /// 提示信息。
    pub message: String,
    /// 当前来源过滤（None 表示全部）。
    pub source: Option<String>,
    /// 当前时间窗口：距现在的毫秒数（None 表示全部）。
    pub since_ms_ago: Option<u64>,
    /// 关键字过滤（空表示不过滤）。
    pub filter: String,
    /// 是否处于过滤输入模式。
    pub filter_mode: bool,
}

/// 插件面板状态。
#[derive(Debug, Clone, Default)]
pub struct PluginPanel {
    /// 插件列表。
    pub entries: Vec<PluginRow>,
    /// 当前选中下标。
    pub selected: usize,
    /// 运行结果/提示。
    pub message: String,
    /// 关键字过滤（id / kind / status，空表示不过滤）。
    pub filter: String,
    /// 是否处于过滤输入模式。
    pub filter_mode: bool,
}

/// 同步/轮换面板状态。
#[derive(Debug, Clone, Default)]
pub struct SyncPanel {
    /// 状态摘要（版本/凭据数/冲突/epoch）。
    pub status: String,
    /// 已配对设备行。
    pub peers: Vec<String>,
    /// 操作提示。
    pub message: String,
    /// 存储摘要（会话日志/数据目录占用）。
    pub storage: String,
    /// 监听端点摘要。
    pub endpoints: String,
    /// 配置明细行（name value/default/valid）。
    pub config_detail: Vec<String>,
    /// 是否展开配置明细。
    pub show_config_detail: bool,
}

/// 成果面板：当前会话识别出的成果清单（新壳共用的 `chorus_core::report`）。
#[derive(Debug, Clone, Default)]
pub struct ResultsPanel {
    /// (是否成功, 标题)。
    pub items: Vec<(bool, String)>,
    /// 当前选中项下标。
    pub selected: usize,
}

/// agent 选择面板一行。
#[derive(Debug, Clone, Default)]
pub struct AgentRow {
    /// 适配器 id（写入会话的 agent 字段）。
    pub id: String,
    /// 实际启动的可执行文件。
    pub program: String,
    /// 是否已安装。
    pub installed: bool,
    /// 协议类型（`cli` / `acp`）。acp 当前未接入，面板里需标注。
    pub protocol: String,
    /// 版本串。
    pub version: String,
    /// 一句话说明（来自 daemon 目录）。
    pub description: String,
}

/// agent 选择面板。
#[derive(Debug, Clone, Default)]
pub struct AgentPanel {
    /// 是否为会话创建独立 git worktree。
    pub worktree: bool,
    /// 候选行（最后一行固定为 shell）。
    pub rows: Vec<AgentRow>,
    /// 当前选中下标。
    pub selected: usize,
    /// 工作区路径（可编辑）。
    pub workspace: String,
    /// 焦点：true=工作区输入，false=列表。
    pub editing_workspace: bool,
}

/// 设备配对面板状态。
#[derive(Debug, Clone, Default)]
pub struct PairingPanel {
    /// 本机设备公钥。
    pub own_pubkey: Option<String>,
    /// 对端公钥。
    pub peer: String,
    /// 配对 id。
    pub id: Option<String>,
    /// 双方一致的 6 位短码。
    pub code: Option<String>,
    /// 面板提示（确认后密文保存路径等）。
    pub message: String,
}

/// TUI 应用状态。
pub struct App {
    /// daemon socket 展示串。
    pub socket: String,
    /// 会话列表。
    pub sessions: Vec<SessionRow>,
    /// 当前选中会话下标。
    pub selected: usize,
    /// 会话健康信息：id → (成果数, 待审批)。
    pub health: std::collections::HashMap<String, (usize, bool)>,
    /// 当前会话 id（用于订阅）。
    pub active: Option<String>,
    /// 原始输出缓冲（保留用于边界/审计；渲染走屏幕状态）。
    pub output: Vec<u8>,
    /// 终端仿真：维护屏幕状态并应答终端查询。
    pub emulator: Emulator,
    /// 是否把按键原样转发给会话（`Ctrl+B` 切换）。
    pub raw_mode: bool,
    /// 状态栏消息。
    pub status: String,
    /// 是否处于输入模式。
    pub input_mode: bool,
    /// 是否需要用户注意（检测到 agent 的信任/登录提示）。
    pub needs_attention: bool,
    /// 当前 needs_attention 是否来自「CLI 前置提示」（信任/登录），而非审批事件。
    pub prompt_hint_active: bool,
    /// 最近一次屏幕文本（用于判断「怎么中断」等 agent 相关提示）。
    pub last_screen_hint: String,
    /// 待审批工具改动的完整说明（多行，含 diff 预览）。
    pub approval_detail: Option<String>,
    /// 是否正在展示改动面板。
    pub show_approval_detail: bool,
    /// 最后一次收到 PTY 输出的本地时间（用于 UI 节流判断）。
    pub last_output_at: Option<std::time::Instant>,
    /// 最后一条事件的**真实发生时间**（unix ms）。
    ///
    /// 静默时长必须由它推算：用本地接收时间会在「订阅回放历史」时误判成
    /// 「刚刚有输出」，从而永远不提示静默（实测踩到：agent 卡住不回，界面显示「已就绪」）。
    pub last_event_ts_ms: u64,
    /// 上次重绘时展示的静默秒数（只在秒数推进时重绘，避免空转）。
    pub last_quiet_shown: u64,
    /// 已预览待确认合并的会话 id（再按 W 才真正合并）。
    pub pending_merge: Option<String>,
    /// 会话过滤串（空表示不过滤）。
    pub session_filter: String,
    /// 输出区搜索串（空表示不搜索）。
    pub search_query: String,
    /// 当前命中序号（0-based，用于 n/N 跳转）。
    pub search_hit_index: usize,
    /// 命中行滚动偏移（行号，0 表示不滚动）。
    pub search_scroll_line: u16,
    /// 全局搜索结果面板（agent, session 短 id, line_no, text）。
    pub global_results: Option<Vec<(String, String, u64, String)>>,
    /// 全局搜索状态行（如「扫描 N 会话，M 处命中」）。
    pub global_status: String,
    /// 是否处于过滤输入模式（`/` 进入）。
    pub filter_mode: bool,
    /// 待审批的会话 id（收到 ApprovalRequested 后设置，y/n 处理）。
    pub pending_approval: Option<String>,
    /// 输入缓冲。
    pub input: String,
    /// 输入行目标（会话 / 配对）。
    pub input_target: InputTarget,
    /// 配对面板（`p` 打开）。
    pub pairing: Option<PairingPanel>,
    /// 插件面板（`l` 打开）。
    pub plugins: Option<PluginPanel>,
    /// 同步面板（`v` 打开）。
    pub sync_panel: Option<SyncPanel>,
    /// 审批自动通过策略面板（`o` 打开）。
    pub policy_panel: Option<PolicyPanel>,
    /// 统一安全审计面板（`u` 打开）。
    pub audit_panel: Option<AuditPanel>,
    /// 成果面板（`R` 打开）。
    pub results_panel: Option<ResultsPanel>,
    /// agent 选择面板（`a` 打开）。
    pub agent_panel: Option<AgentPanel>,
    /// 是否仍在运行（收到退出事件后置 false）。
    pub running: bool,
    /// 输出缓存的版本号：任何改变 `output` / 屏幕的操作都 +1。
    /// 用于让 `login_url()` 的结果缓存失效（见 `login_url` 的注释）。
    output_gen: Cell<u64>,
    /// `login_url()` 的结果缓存：(版本号, 结果)。render() 每帧都会调 status_line() →
    /// login_url()，而后者要 `from_utf8_lossy(64KB)` + `reflow_urls` 两次 ——
    /// 实测 64KB 输出时 **2.5ms/次**（基准见验证日志）。缓存后空闲/无变化帧几乎为 0。
    login_url_cache: RefCell<(u64, Option<String>)>,
    /// `output_text()` 的缓存：(世代, 屏幕文本)。
    /// 实测 `apply()` 每个 PtyChunk 都会调一次 `output_text()`（检测提示），
    /// 66KB 输出下 122µs/次 —— 实测 1500 chunk 的 apply 耗时 399ms，其中一半在这。
    /// 同一世代的屏幕文本不变，直接复用。
    screen_text_cache: RefCell<(u64, String)>,
}

impl App {
    /// 新建应用状态。
    pub fn new(socket: String, sessions: Vec<SessionRow>, selected: usize) -> Self {
        let active = sessions.get(selected).map(|s| s.id.clone());
        Self {
            socket,
            sessions,
            selected,
            health: std::collections::HashMap::new(),
            active,
            output: Vec::new(),
            emulator: Emulator::new(40, 120),
            raw_mode: false,
            status: "q 退出 · i 输入 · x 诊断包 · Ctrl+B 原始按键 · n 演示 · c Claude · o 审批策略"
                .into(),
            input_mode: false,
            session_filter: String::new(),
            search_query: String::new(),
            search_hit_index: 0,
            search_scroll_line: 0,
            global_results: None,
            global_status: String::new(),
            filter_mode: false,
            needs_attention: false,
            prompt_hint_active: false,
            last_screen_hint: String::new(),
            approval_detail: None,
            show_approval_detail: false,
            last_output_at: None,
            last_event_ts_ms: 0,
            last_quiet_shown: 0,
            pending_merge: None,
            pending_approval: None,
            input: String::new(),
            input_target: InputTarget::Session,
            pairing: None,
            plugins: None,
            sync_panel: None,
            policy_panel: None,
            audit_panel: None,
            results_panel: None,
            agent_panel: None,
            running: true,
            output_gen: Cell::new(0),
            login_url_cache: RefCell::new((u64::MAX, None)),
            screen_text_cache: RefCell::new((u64::MAX, String::new())),
        }
    }

    /// 标记「输出/屏幕变了」—— 让 login_url 缓存失效。
    fn bump_output_gen(&self) {
        self.output_gen.set(self.output_gen.get().wrapping_add(1));
    }

    /// 终端尺寸变化（main 的 Resize 事件走这里，保证缓存失效）。
    pub fn resize_emulator(&mut self, rows: u16, cols: u16) {
        self.emulator.resize(rows, cols);
        self.bump_output_gen();
    }

    /// 追加事件；返回需要回写给 PTY 的终端查询应答。
    pub fn apply(&mut self, record: &EventRecord) -> Vec<u8> {
        let mut replies = Vec::new();
        match &record.event {
            Event::PtyChunk { data, .. } => {
                self.output.extend_from_slice(data);
                if self.output.len() > MAX_OUTPUT {
                    let cut = self.output.len() - MAX_OUTPUT;
                    self.output.drain(..cut);
                }
                replies = self.emulator.feed(data);
                self.bump_output_gen();
                self.last_output_at = Some(std::time::Instant::now());
                self.last_event_ts_ms = record.ts_ms;
                // 交互式 agent CLI 的前置提示（信任目录 / 登录）。
                // CLI 输出常被 PTY 分片、夹带光标控制序列，因此扫描「尾部全文」而非单分片。
                // 只看「当前可见屏幕」：信任页只出现一次，用尾部历史判断会导致
                // 提示消失后状态栏永久卡在「按 i 回答」上（实测踩到）。
                let screen = self.output_text();
                // 记住当前屏幕：用于判断「怎么中断」（各家按键不同）
                self.last_screen_hint = screen.clone();
                match detect_prompt_hint(&screen) {
                    Some(hint) => {
                        self.status = hint;
                        self.needs_attention = true;
                        self.prompt_hint_active = true;
                    }
                    None => {
                        // 用显式标记而不是匹配中文文案：文案改一个字就会漏清（本缺陷根因）。
                        if self.prompt_hint_active {
                            self.prompt_hint_active = false;
                            self.needs_attention = false;
                            self.status = "已就绪".into();
                        }
                    }
                }
            }
            Event::ToolCall { tool, .. } => {
                self.last_event_ts_ms = record.ts_ms;
                self.status = format!("工具调用: {tool}");
            }
            Event::ApprovalRequested {
                session,
                reason,
                detail,
            } => {
                // 多行 detail（含 diff）不能塞进单行状态栏：摘要进状态栏，
                // 完整内容进 approval_detail，由输出面板展示。
                let summary = detail.lines().next().unwrap_or("").trim().to_string();
                self.status = if summary.is_empty() {
                    format!("需审批: {reason}（y 批准 / n 拒绝 · d 查看改动）")
                } else {
                    format!("需审批: {reason} · {summary}（y 批准 / n 拒绝 · d 查看改动）")
                };
                self.approval_detail = if detail.trim().is_empty() {
                    None
                } else {
                    Some(detail.clone())
                };
                self.needs_attention = true;
                self.pending_approval = Some(session.clone());
            }
            Event::ApprovalResolved { approved, .. } => {
                self.status = if *approved {
                    "审批已通过".into()
                } else {
                    "审批已拒绝".into()
                };
                self.needs_attention = false;
                self.pending_approval = None;
                self.approval_detail = None;
            }
            Event::SessionResized { rows, cols, .. } => {
                self.emulator.resize(*rows, *cols);
                self.bump_output_gen();
            }
            Event::SessionExited { code, .. } => {
                self.status = format!("会话已退出，code={code}");
                self.running = false;
            }
            Event::AgentSpawned { agent, pid, .. } => {
                self.status = format!("agent={agent} pid={pid}");
            }
            Event::LogTruncated {
                dropped_through_seq,
                ..
            } => {
                self.status = format!("历史日志已压缩（丢弃到 seq {dropped_through_seq}）");
            }
            _ => {}
        }
        replies
    }

    /// 当前屏幕文本（由终端仿真维护，已解析光标/清屏等控制序列）。
    ///
    /// 带世代缓存：`apply()` 每个 PtyChunk 都会调用它，`render()` 每帧也要用一次。
    /// 屏幕只在 output_gen 变化时才变（所有改屏的地方都 bump 过）。
    pub fn output_text(&self) -> String {
        let generation = self.output_gen.get();
        if let Ok(cache) = self.screen_text_cache.try_borrow()
            && cache.0 == generation
        {
            return cache.1.clone();
        }
        let text = self.emulator.screen_text();
        if let Ok(mut cache) = self.screen_text_cache.try_borrow_mut() {
            *cache = (generation, text.clone());
        }
        text
    }

    /// 用户回话（发送输入）后清除「需要关注」状态。
    /// 当前屏幕里的登录链接（完整形式，已把折行拼回）。
    ///
    /// 同时看「渲染后的屏幕」与「原始输出缓冲」：屏幕会把 URL 折行并混入边框字符，
    /// 原始缓冲里则是连续的一整段，两者取更长的那个。
    pub fn login_url(&self) -> Option<String> {
        // 缓存：`render()` 每帧都会走 `status_line()` → 这里。
        // 实测 64KB 输出下每次约 **2.5ms**（from_utf8_lossy + reflow_urls 两次），
        // 而流式输出时每帧都重绘 → 白白烧 CPU。只有输出/屏幕变了（output_gen）才重算。
        let generation = self.output_gen.get();
        if let Ok(cache) = self.login_url_cache.try_borrow()
            && cache.0 == generation
        {
            return cache.1.clone();
        }
        let from_screen = chorus_core::prompt::extract_url(&self.output_text());
        let raw = String::from_utf8_lossy(&self.output).to_string();
        let from_raw = chorus_core::prompt::extract_url(&raw);
        let result = match (from_screen, from_raw) {
            (Some(a), Some(b)) => Some(if b.len() > a.len() { b } else { a }),
            (Some(a), None) => Some(a),
            (None, b) => b,
        };
        if let Ok(mut cache) = self.login_url_cache.try_borrow_mut() {
            *cache = (generation, result.clone());
        }
        result
    }

    /// 状态栏文案：登录链接太长放不下，折叠成「按 u 复制」提示。
    pub fn status_line(&self) -> String {
        // 只在链接确实像登录链接时才提示：agent 输出里常夹带文档链接，
        // 见到 URL 就喊「需要登录」会误报（实测 claude 的账单说明里就有文档链接）。
        if let Some(url) = self.login_url()
            && chorus_core::prompt::looks_like_login_url(&url)
        {
            return format!(
                "agent 需要登录：按 u 复制链接（{} 字符）到剪贴板，或用浏览器打开",
                url.chars().count()
            );
        }
        self.status.clone()
    }

    /// 长时间无输出时的状态栏后缀（20s 起提示，帮用户区分「卡住」与「在等」）。
    ///
    /// 超过 3 分钟时明确提示「可能卡住」——实测 claude 在复杂任务里会停在
    /// `Effecting…` 且长时间不推进，只说「已静默」力度不够。
    pub fn quiet_suffix(&self) -> Option<String> {
        let secs = self.silent_secs()?;
        if secs >= 180 {
            Some(format!(
                "（已静默 {}m{}s · agent 可能已卡住，可 {} 中断）",
                secs / 60,
                secs % 60,
                chorus_core::prompt::interrupt_key_hint(&self.last_screen_hint)
            ))
        } else if secs >= 20 {
            Some(format!("（已静默 {secs}s）"))
        } else {
            None
        }
    }

    /// 距最后一条事件已过去多少秒（按事件真实时间戳算，回放历史不会误判）。
    pub fn silent_secs(&self) -> Option<u64> {
        if self.last_event_ts_ms == 0 {
            return None;
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_millis() as u64;
        Some(now.saturating_sub(self.last_event_ts_ms) / 1000)
    }

    pub fn clear_attention(&mut self) {
        self.needs_attention = false;
    }

    /// 用快照尾部填充屏幕（日志压缩后的冷恢复，避免回放全部历史）。
    pub fn seed_screen(&mut self, tail: &str) {
        self.output.clear();
        self.emulator = Emulator::new(40, 120);
        let _ = self.emulator.feed(tail.as_bytes());
        self.bump_output_gen();
        self.status = "已从会话快照恢复（历史日志被压缩）".into();
        self.needs_attention = false;
    }

    /// 清空输出/屏幕（切换会话时用）。
    pub fn clear_output(&mut self) {
        self.output.clear();
        self.emulator = Emulator::new(40, 120);
        self.bump_output_gen();
    }

    /// 选中下一个会话。
    pub fn select_next(&mut self) {
        if !self.sessions.is_empty() {
            self.selected = (self.selected + 1) % self.sessions.len();
            self.active = self.sessions.get(self.selected).map(|s| s.id.clone());
        }
    }

    /// 选中上一个会话。
    pub fn select_prev(&mut self) {
        if !self.sessions.is_empty() {
            self.selected = (self.selected + self.sessions.len() - 1) % self.sessions.len();
            self.active = self.sessions.get(self.selected).map(|s| s.id.clone());
        }
    }

    /// 当前选中会话是否处于中断状态（可 resume）。
    pub fn selected_interrupted(&self) -> bool {
        self.sessions
            .get(self.selected)
            .map(|session| session.interrupted)
            .unwrap_or(false)
    }

    /// 更新会话健康信息（来自 `list health=1`）。
    pub fn set_health(&mut self, rows: &[serde_json::Value]) {
        let mut health = std::collections::HashMap::new();
        for row in rows {
            let Some(id) = row.get("id").and_then(|v| v.as_str()) else {
                continue;
            };
            health.insert(
                id.to_string(),
                (
                    row.get("results_count")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0) as usize,
                    row.get("approval_pending")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false),
                ),
            );
        }
        self.health = health;
    }

    /// 用最新列表刷新会话并选中指定 id（resume 后使用）。
    pub fn replace_sessions(&mut self, sessions: Vec<SessionRow>, select_id: &str) {
        self.selected = sessions
            .iter()
            .position(|session| session.id == select_id)
            .unwrap_or(0);
        self.active = sessions
            .get(self.selected)
            .map(|session| session.id.clone());
        self.sessions = sessions;
    }

    /// 进入输入模式（默认目标为会话）。
    pub fn begin_input(&mut self) {
        self.input_target = InputTarget::Session;
        self.input_mode = true;
        self.input.clear();
    }

    /// 进入输出区搜索输入模式。
    /// 打开/关闭「待审批改动」面板（展示 diff 预览）。
    pub fn toggle_approval_detail(&mut self) {
        if self.approval_detail.is_some() {
            self.show_approval_detail = !self.show_approval_detail;
        } else {
            self.status = "当前没有待审批的改动".into();
        }
    }

    pub fn begin_search(&mut self) {
        self.input_target = InputTarget::Search;
        self.input_mode = true;
        self.input.clear();
    }

    /// 提交搜索串（空串表示清除）。
    pub fn commit_search(&mut self) {
        self.search_query = self.input.trim().to_string();
        self.input_mode = false;
        self.input.clear();
        self.search_hit_index = 0;
        self.search_scroll_line = 0;
        self.status = if self.search_query.is_empty() {
            "已清除搜索".into()
        } else {
            let hits = self.search_hit_indices();
            format!(
                "搜索: {}（{} 处 · n/N 跳转）",
                self.search_query,
                hits.len()
            )
        };
    }

    /// 关闭搜索。
    pub fn clear_search(&mut self) {
        self.search_query.clear();
        self.search_hit_index = 0;
        self.search_scroll_line = 0;
        self.input_mode = false;
        self.input.clear();
        self.status = "已清除搜索".into();
    }

    /// 命中行在输出文本中的行号列表（按出现顺序）。
    pub fn search_hit_indices(&self) -> Vec<usize> {
        if self.search_query.is_empty() {
            return Vec::new();
        }
        let needle = self.search_query.to_lowercase();
        self.output_text()
            .lines()
            .enumerate()
            .filter(|(_, line)| line.to_lowercase().contains(&needle))
            .map(|(index, _)| index)
            .collect()
    }

    /// n/N 跳转：移动命中序号并把该行滚动到视口顶部。
    pub fn search_jump(&mut self, delta: isize) {
        let hits = self.search_hit_indices();
        if hits.is_empty() {
            self.status = "没有命中".into();
            return;
        }
        let next = self.search_hit_index as isize + delta;
        self.search_hit_index = if next < 0 {
            hits.len() - 1
        } else {
            (next as usize) % hits.len()
        };
        self.search_scroll_line = hits[self.search_hit_index].min(u16::MAX as usize) as u16;
        self.status = format!(
            "命中 {}/{}（第 {} 行）",
            self.search_hit_index + 1,
            hits.len(),
            hits[self.search_hit_index] + 1
        );
    }

    /// 当前输出中命中搜索词的行数。
    pub fn search_hit_lines(&self) -> usize {
        if self.search_query.is_empty() {
            return 0;
        }
        let needle = self.search_query.to_lowercase();
        self.output_text()
            .lines()
            .filter(|line| line.to_lowercase().contains(&needle))
            .count()
    }

    /// 进入配对输入模式（输入对端公钥）。
    pub fn begin_pairing_input(&mut self) {
        self.input_target = InputTarget::PairingPeer;
        self.input_mode = true;
        self.input.clear();
    }

    /// 进入配对密文导入模式（输入文件路径）。
    pub fn begin_pairing_sealed_input(&mut self) {
        self.input_target = InputTarget::PairingSealed;
        self.input_mode = true;
        self.input.clear();
    }

    /// 打开同步面板。
    pub fn open_sync(
        &mut self,
        status: String,
        peers: Vec<String>,
        storage: String,
        endpoints: String,
    ) {
        self.sync_panel = Some(SyncPanel {
            status,
            peers,
            message: "r 轮换主密钥 · c 配置明细 · Esc 关闭".into(),
            storage,
            endpoints,
            config_detail: Vec::new(),
            show_config_detail: false,
        });
    }

    /// 关闭同步面板。
    pub fn close_sync(&mut self) {
        self.sync_panel = None;
    }

    /// 同步面板提示。
    pub fn set_sync_message(&mut self, message: impl Into<String>) {
        if let Some(panel) = &mut self.sync_panel {
            panel.message = message.into();
        }
    }

    /// 更新同步面板状态。
    pub fn update_sync(&mut self, status: String, peers: Vec<String>) {
        if let Some(panel) = &mut self.sync_panel {
            panel.status = status;
            panel.peers = peers;
        }
    }

    /// 打开审批策略面板。
    pub fn open_policy(&mut self, rules: Vec<String>, history: Vec<String>) {
        let message = "a 添加当前工作区 · d 删除选中 · Esc 关闭".to_string();
        self.policy_panel = Some(PolicyPanel {
            rules,
            selected: 0,
            message,
            history,
        });
    }

    /// 关闭审批策略面板。
    pub fn close_policy(&mut self) {
        self.policy_panel = None;
    }

    /// 更新策略列表。
    pub fn update_policy(&mut self, rules: Vec<String>, history: Vec<String>) {
        if let Some(panel) = &mut self.policy_panel {
            panel.rules = rules;
            panel.history = history;
            if panel.selected >= panel.rules.len() {
                panel.selected = panel.rules.len().saturating_sub(1);
            }
        }
    }

    /// 策略面板提示。
    pub fn set_policy_message(&mut self, message: impl Into<String>) {
        if let Some(panel) = &mut self.policy_panel {
            panel.message = message.into();
        }
    }

    /// 策略面板移动选择。
    pub fn policy_move(&mut self, delta: i32) {
        if let Some(panel) = &mut self.policy_panel {
            if panel.rules.is_empty() {
                return;
            }
            let len = panel.rules.len() as i32;
            let mut index = panel.selected as i32 + delta;
            if index < 0 {
                index = 0;
            }
            if index >= len {
                index = len - 1;
            }
            panel.selected = index as usize;
        }
    }

    /// 选中的策略规则。
    pub fn selected_policy(&self) -> Option<String> {
        self.policy_panel
            .as_ref()
            .and_then(|panel| panel.rules.get(panel.selected).cloned())
    }

    /// 打开统一审计面板。
    /// 审计面板内进入关键字过滤输入。
    pub fn begin_audit_filter(&mut self) {
        if let Some(panel) = &mut self.audit_panel {
            panel.filter_mode = true;
            self.status = "过滤审计：输入关键字后回车（Esc 清除）".into();
        }
    }

    /// 追加审计过滤字符。
    pub fn push_audit_filter_char(&mut self, ch: char) {
        if let Some(panel) = &mut self.audit_panel {
            panel.filter.push(ch);
        }
    }

    /// 删除审计过滤字符。
    pub fn pop_audit_filter_char(&mut self) {
        if let Some(panel) = &mut self.audit_panel {
            panel.filter.pop();
        }
    }

    /// 结束审计过滤输入（保留过滤串）。
    pub fn commit_audit_filter(&mut self) {
        if let Some(panel) = &mut self.audit_panel {
            panel.filter_mode = false;
            self.status = if panel.filter.is_empty() {
                "已清除审计过滤".into()
            } else {
                format!("审计过滤: {}", panel.filter)
            };
        }
    }

    /// 清除审计过滤并退出输入模式。
    pub fn clear_audit_filter(&mut self) {
        if let Some(panel) = &mut self.audit_panel {
            panel.filter.clear();
            panel.filter_mode = false;
        }
        self.status = "已清除审计过滤".into();
    }

    /// 按审计面板关键字过滤后的行。
    pub fn visible_audit_lines(&self) -> Vec<String> {
        let Some(panel) = &self.audit_panel else {
            return Vec::new();
        };
        if panel.filter.is_empty() {
            return panel.lines.clone();
        }
        let needle = panel.filter.to_lowercase();
        panel
            .lines
            .iter()
            .filter(|line| line.to_lowercase().contains(&needle))
            .cloned()
            .collect()
    }

    /// 打开成果面板。
    pub fn open_results(&mut self, items: Vec<(bool, String)>) {
        self.results_panel = Some(ResultsPanel { selected: 0, items });
        self.status = "成果面板（↑/↓ 选择 · E 导出 · Esc 关闭）".into();
    }

    /// 打开 agent 选择面板。
    pub fn open_agents(&mut self, rows: Vec<AgentRow>) {
        self.open_agents_inner(rows);
    }

    /// 面板打开后的刷新（保留当前选择）。
    pub fn refresh_agents(&mut self, rows: Vec<AgentRow>) {
        let Some(panel) = self.agent_panel.as_mut() else {
            return;
        };
        let keep = panel.selected;
        let _ = panel;
        self.open_agents_inner(rows);
        if let Some(panel) = self.agent_panel.as_mut() {
            panel.selected = keep.min(panel.rows.len().saturating_sub(1));
        }
        self.status = "agent 目录已刷新".into();
    }

    fn open_agents_inner(&mut self, mut rows: Vec<AgentRow>) {
        if !rows.iter().any(|row| row.id == "shell") {
            rows.push(AgentRow {
                id: "shell".into(),
                program: "sh".into(),
                installed: true,
                protocol: "cli".into(),
                version: "排障/演示".into(),
                description: String::new(),
            });
        }
        self.agent_panel = Some(AgentPanel {
            worktree: false,
            rows,
            selected: 0,
            workspace: "/tmp".into(),
            editing_workspace: false,
        });
    }

    /// 关闭 agent 面板。
    pub fn close_agents(&mut self) {
        self.agent_panel = None;
    }

    /// 面板内移动选中项（回环）。
    pub fn agent_move(&mut self, delta: isize) {
        let Some(panel) = self.agent_panel.as_mut() else {
            return;
        };
        if panel.rows.is_empty() {
            return;
        }
        let next = panel.selected as isize + delta;
        panel.selected = if next < 0 {
            panel.rows.len() - 1
        } else {
            (next as usize) % panel.rows.len()
        };
    }

    /// 切换面板焦点（列表 ↔ 工作区输入）。
    pub fn agent_toggle_focus(&mut self) {
        if let Some(panel) = self.agent_panel.as_mut() {
            panel.editing_workspace = !panel.editing_workspace;
        }
    }

    /// 编辑工作区路径（追加字符）。
    pub fn agent_workspace_push(&mut self, ch: char) {
        if let Some(panel) = self.agent_panel.as_mut() {
            panel.workspace.push(ch);
        }
    }

    /// 删除工作区末尾字符。
    pub fn agent_workspace_backspace(&mut self) {
        if let Some(panel) = self.agent_panel.as_mut() {
            panel.workspace.pop();
        }
    }

    /// 当前工作区路径（空则回退 /tmp）。
    pub fn agent_workspace(&self) -> String {
        let value = self
            .agent_panel
            .as_ref()
            .map(|panel| panel.workspace.trim().to_string())
            .unwrap_or_default();
        if value.is_empty() {
            "/tmp".into()
        } else {
            value
        }
    }

    /// 当前选中的 agent（未安装返回 None）。
    pub fn selected_agent(&self) -> Option<AgentRow> {
        let panel = self.agent_panel.as_ref()?;
        panel
            .rows
            .get(panel.selected)
            .filter(|row| row.installed)
            .cloned()
    }

    /// 关闭成果面板。
    pub fn close_results(&mut self) {
        self.results_panel = None;
        self.status = "已关闭成果面板".into();
    }

    /// 成果面板选择移动。
    pub fn results_move(&mut self, delta: isize) {
        let Some(panel) = &mut self.results_panel else {
            return;
        };
        if panel.items.is_empty() {
            return;
        }
        let next = panel.selected as isize + delta;
        panel.selected = next.clamp(0, panel.items.len() as isize - 1) as usize;
    }

    pub fn open_audit(&mut self, lines: Vec<String>) {
        self.audit_panel = Some(AuditPanel {
            lines,
            message: Self::audit_message(None, None),
            source: None,
            since_ms_ago: None,
            filter: String::new(),
            filter_mode: false,
        });
    }

    /// 设置同步面板的配置明细行。
    pub fn set_sync_config_detail(&mut self, lines: Vec<String>) {
        if let Some(panel) = &mut self.sync_panel {
            panel.config_detail = lines;
        }
    }

    /// 切换同步面板配置明细展开状态。
    pub fn toggle_sync_config_detail(&mut self) {
        if let Some(panel) = &mut self.sync_panel {
            panel.show_config_detail = !panel.show_config_detail;
            self.status = if panel.show_config_detail {
                "已展开配置明细".into()
            } else {
                "已收起配置明细".into()
            };
        }
    }

    fn audit_message(source: Option<&str>, since_ms_ago: Option<u64>) -> String {
        let window = match since_ms_ago {
            None => "全部".to_string(),
            Some(ms) if ms <= 60 * 60 * 1000 => "1h".to_string(),
            Some(ms) if ms <= 24 * 60 * 60 * 1000 => "24h".to_string(),
            Some(_) => "7d".to_string(),
        };
        format!(
            "来源: {} · 窗口: {} · f 来源 · t 窗口 · r 刷新 · Esc 关闭",
            source.unwrap_or("全部"),
            window
        )
    }

    /// 当前时间窗口（用于请求 since）。
    pub fn audit_since_ms(&self) -> Option<u64> {
        self.audit_panel
            .as_ref()
            .and_then(|panel| panel.since_ms_ago)
            .map(|ago| {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0);
                now.saturating_sub(ago)
            })
    }

    /// 切换时间窗口（全部 → 1h → 24h → 7d → 全部）。
    pub fn cycle_audit_window(&mut self) {
        let Some(panel) = &mut self.audit_panel else {
            return;
        };
        let next = match panel.since_ms_ago {
            None => Some(60 * 60 * 1000),
            Some(ms) if ms == 60 * 60 * 1000 => Some(24 * 60 * 60 * 1000),
            Some(ms) if ms == 24 * 60 * 60 * 1000 => Some(7 * 24 * 60 * 60 * 1000),
            Some(_) => None,
        };
        panel.since_ms_ago = next;
        panel.message = Self::audit_message(panel.source.as_deref(), next);
    }

    /// 更新审计面板内容。
    pub fn update_audit(&mut self, lines: Vec<String>) {
        if let Some(panel) = &mut self.audit_panel {
            panel.lines = lines;
            panel.message = Self::audit_message(panel.source.as_deref(), panel.since_ms_ago);
        }
    }

    /// 切换来源过滤（None → policy → vault → plugin → None），返回新来源。
    pub fn cycle_audit_source(&mut self) -> Option<String> {
        let Some(panel) = &mut self.audit_panel else {
            return None;
        };
        let next = match panel.source.as_deref() {
            None => Some("policy".to_string()),
            Some("policy") => Some("vault".to_string()),
            Some("vault") => Some("plugin".to_string()),
            Some(_) => None,
        };
        panel.source = next.clone();
        panel.message = Self::audit_message(next.as_deref(), panel.since_ms_ago);
        next
    }

    /// 关闭统一审计面板。
    pub fn close_audit(&mut self) {
        self.audit_panel = None;
    }

    /// 打开插件面板。
    pub fn open_plugins(&mut self, entries: Vec<PluginRow>) {
        let message = if entries.is_empty() {
            "（没有可用插件）".to_string()
        } else {
            "↑/↓ 选择 · r 运行 · Esc 关闭".to_string()
        };
        self.plugins = Some(PluginPanel {
            entries,
            selected: 0,
            message,
            filter: String::new(),
            filter_mode: false,
        });
    }

    /// 关闭插件面板。
    pub fn close_plugins(&mut self) {
        self.plugins = None;
    }

    /// 按过滤串筛出可见插件（id/kind/status，大小写不敏感）。
    pub fn visible_plugins(&self) -> Vec<&PluginRow> {
        let Some(panel) = &self.plugins else {
            return Vec::new();
        };
        if panel.filter.is_empty() {
            return panel.entries.iter().collect();
        }
        let needle = panel.filter.to_lowercase();
        panel
            .entries
            .iter()
            .filter(|row| {
                format!("{} {} {}", row.id, row.kind, row.status)
                    .to_lowercase()
                    .contains(&needle)
            })
            .collect()
    }

    /// 插件面板内进入关键字过滤。
    pub fn begin_plugin_filter(&mut self) {
        if let Some(panel) = &mut self.plugins {
            panel.filter_mode = true;
            self.status = "过滤插件：输入关键字后回车（Esc 清除）".into();
        }
    }

    /// 追加插件过滤字符。
    pub fn push_plugin_filter_char(&mut self, ch: char) {
        if let Some(panel) = &mut self.plugins {
            panel.filter.push(ch);
            panel.selected = 0;
        }
    }

    /// 删除插件过滤字符。
    pub fn pop_plugin_filter_char(&mut self) {
        if let Some(panel) = &mut self.plugins {
            panel.filter.pop();
            panel.selected = 0;
        }
    }

    /// 结束插件过滤输入（保留过滤串）。
    pub fn commit_plugin_filter(&mut self) {
        if let Some(panel) = &mut self.plugins {
            panel.filter_mode = false;
            self.status = if panel.filter.is_empty() {
                "已清除插件过滤".into()
            } else {
                format!("插件过滤: {}", panel.filter)
            };
        }
    }

    /// 清除插件过滤并退出输入模式。
    pub fn clear_plugin_filter(&mut self) {
        if let Some(panel) = &mut self.plugins {
            panel.filter.clear();
            panel.filter_mode = false;
            panel.selected = 0;
        }
        self.status = "已清除插件过滤".into();
    }

    /// 插件选择移动（delta 为 ±1，越界截断）。
    pub fn plugins_move(&mut self, delta: isize) {
        let visible = self.visible_plugins().len();
        if visible == 0 {
            return;
        }
        if let Some(panel) = &mut self.plugins {
            let next = panel.selected as isize + delta;
            panel.selected = next.clamp(0, visible as isize - 1) as usize;
        }
    }

    /// 选中插件的 id。
    pub fn selected_plugin(&self) -> Option<String> {
        self.visible_plugins()
            .get(
                self.plugins
                    .as_ref()
                    .map(|panel| panel.selected)
                    .unwrap_or(0),
            )
            .map(|row| row.id.clone())
    }

    /// 插件面板提示（运行结果等）。
    pub fn set_plugin_message(&mut self, message: impl Into<String>) {
        if let Some(panel) = &mut self.plugins {
            panel.message = message.into();
        }
    }

    /// 打开配对面板。
    pub fn open_pairing(&mut self, own_pubkey: Option<String>) {
        self.pairing = Some(PairingPanel {
            own_pubkey,
            message: "i 输入对端公钥发起配对 · c 确认 · o 导入密文 · Esc 关闭".into(),
            ..PairingPanel::default()
        });
    }

    /// 关闭配对面板。
    pub fn close_pairing(&mut self) {
        self.pairing = None;
        self.input_mode = false;
    }

    /// 记录配对发起结果。
    pub fn pairing_initiated(&mut self, id: String, code: String) {
        if let Some(panel) = &mut self.pairing {
            panel.id = Some(id);
            panel.code = Some(code);
            panel.message = "核对短码后按 c 确认".into();
        }
    }

    /// 记录配对确认结果（密文保存路径）。
    pub fn pairing_confirmed(&mut self, path: String) {
        if let Some(panel) = &mut self.pairing {
            panel.message = format!("已确认，密文已保存: {path}");
        }
    }

    /// 退出输入模式（丢弃缓冲）。
    pub fn cancel_input(&mut self) {
        self.input_mode = false;
        self.input.clear();
    }

    /// 输入一个字符。
    pub fn push_char(&mut self, ch: char) {
        self.input.push(ch);
    }

    /// 退格。
    pub fn backspace(&mut self) {
        self.input.pop();
    }

    /// 取出输入内容（进入发送流程后调用）。
    pub fn take_input(&mut self) -> String {
        self.input_mode = false;
        std::mem::take(&mut self.input)
    }

    /// 通过适配器创建 Claude 会话（未安装时返回错误）。
    pub fn create_claude(&mut self, client: &mut DaemonClient) -> std::io::Result<()> {
        let adapter = ClaudeCode;
        let detection = adapter.detect();
        if !detection.installed {
            return Err(std::io::Error::other("未检测到 claude CLI"));
        }
        let spec = adapter.spawn_spec("/tmp");
        let id = client.create(&spec.program, &spec.args, adapter.id(), "/tmp")?;
        self.sessions = client.list()?;
        self.selected = self
            .sessions
            .iter()
            .position(|s| s.id == id)
            .unwrap_or(self.selected);
        self.active = Some(id);
        self.status = format!(
            "已创建 Claude 会话（{}）",
            detection.version.unwrap_or_default()
        );
        Ok(())
    }

    /// 通过 daemon 创建演示会话。
    pub fn create_demo(&mut self, client: &mut DaemonClient) -> std::io::Result<()> {
        let id = client.create(
            "sh",
            &[
                "-c".to_string(),
                "printf 'hello from chorus\\n'; sleep 300".to_string(),
            ],
            "demo-agent",
            "/tmp/workspace",
        )?;
        self.sessions = client.list()?;
        self.selected = self
            .sessions
            .iter()
            .position(|s| s.id == id)
            .unwrap_or(self.selected);
        self.active = Some(id);
        self.status = "已创建演示会话".into();
        Ok(())
    }

    /// 向当前会话发送 `ping`（演示输入通路）。
    pub fn send_ping(&mut self, client: &mut DaemonClient) -> std::io::Result<()> {
        let Some(id) = self.active.clone() else {
            return Ok(());
        };
        client.input(&id, "ping\n")?;
        self.status = "已发送 ping".into();
        Ok(())
    }

    /// 渲染一帧。
    /// 按当前过滤串筛出可见会话（id / agent / 状态，大小写不敏感）。
    pub fn visible_sessions(&self) -> Vec<&SessionRow> {
        if self.session_filter.is_empty() {
            return self.sessions.iter().collect();
        }
        let needle = self.session_filter.to_lowercase();
        self.sessions
            .iter()
            .filter(|row| {
                let state = match row.exit_code {
                    Some(code) => format!("exit={code}"),
                    None if row.interrupted => "interrupted".to_string(),
                    None => "running".to_string(),
                };
                format!("{} {} {state}", row.id, row.agent)
                    .to_lowercase()
                    .contains(&needle)
            })
            .collect()
    }

    /// 进入过滤输入模式。
    pub fn begin_filter(&mut self) {
        self.filter_mode = true;
        self.status = "过滤会话：输入关键字后回车（Esc 清除）".into();
    }

    /// 追加过滤字符。
    pub fn push_filter_char(&mut self, ch: char) {
        self.session_filter.push(ch);
    }

    /// 删除过滤字符。
    pub fn pop_filter_char(&mut self) {
        self.session_filter.pop();
    }

    /// 结束过滤输入（保留过滤串）。
    pub fn commit_filter(&mut self) {
        self.filter_mode = false;
        self.status = if self.session_filter.is_empty() {
            "已清除会话过滤".into()
        } else {
            format!("过滤: {}", self.session_filter)
        };
    }

    /// 清除过滤并退出输入模式。
    pub fn clear_filter(&mut self) {
        self.session_filter.clear();
        self.filter_mode = false;
        self.status = "已清除会话过滤".into();
    }

    pub fn render(&self, frame: &mut Frame) {
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(1),
                Constraint::Min(3),
                Constraint::Length(1),
            ])
            .split(frame.area());

        let header = Line::from(vec![
            " Chorus ".bold(),
            format!("· {} ", self.socket).into(),
            if self.session_filter.is_empty() {
                format!("· {} sessions ", self.sessions.len()).into()
            } else {
                format!(
                    "· {}/{} sessions · 过滤: {} ",
                    self.visible_sessions().len(),
                    self.sessions.len(),
                    self.session_filter
                )
                .into()
            },
        ]);
        frame.render_widget(
            Paragraph::new(header).style(Style::default().bg(Color::DarkGray)),
            chunks[0],
        );

        let body = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Length(34), Constraint::Min(20)])
            .split(chunks[1]);

        let items: Vec<ListItem> = self
            .visible_sessions()
            .into_iter()
            .map(|s| {
                let state = match s.exit_code {
                    Some(code) => format!("exit={code}"),
                    None if s.interrupted => "interrupted".to_string(),
                    None => "running".to_string(),
                };
                let (results, pending) = self.health.get(&s.id).copied().unwrap_or_default();
                let mut extra = String::new();
                if results > 0 {
                    extra.push_str(&format!(" ✓{results}"));
                }
                if pending {
                    extra.push_str(" 需审批");
                }
                let age = chorus_proto::age_label(s.created_ms);
                let age_part = if age.is_empty() {
                    String::new()
                } else {
                    format!(" · {age}")
                };
                ListItem::new(vec![
                    Line::from(s.id.clone()),
                    Line::from(format!("  {} · {state}{age_part}{extra}", s.agent)),
                ])
            })
            .collect();
        let list = List::new(items)
            .block(Block::default().borders(Borders::ALL).title("Sessions"))
            .highlight_style(Style::default().add_modifier(Modifier::REVERSED))
            .highlight_symbol("› ");
        let mut state = ratatui::widgets::ListState::default();
        state.select(Some(self.selected));
        frame.render_stateful_widget(list, body[0], &mut state);

        let show_detail = self.show_approval_detail
            || (self.approval_detail.is_some()
                && std::env::var("CHORUS_TUI_OPEN_APPROVAL").is_ok());
        let output_body = if show_detail && let Some(detail) = &self.approval_detail {
            let mut lines: Vec<Line> = detail
                .lines()
                .map(|line| {
                    let style = if line.starts_with('+') {
                        Style::default().fg(Color::Green)
                    } else if line.starts_with('-') {
                        Style::default().fg(Color::Red)
                    } else {
                        Style::default()
                    };
                    Line::styled(line.to_string(), style)
                })
                .collect();
            lines.push(Line::from(String::new()));
            lines.push(Line::from("y 批准 · n 拒绝 · d 关闭"));
            Paragraph::new(Text::from(lines))
                .block(Block::default().borders(Borders::ALL).title("待审批改动"))
                .wrap(Wrap { trim: false })
        } else if let Some(hits) = &self.global_results {
            let mut lines = vec![Line::from(self.global_status.clone())];
            lines.push(Line::from(String::new()));
            for (agent, session, line_no, text) in hits.iter().take(200) {
                let short: String = session
                    .chars()
                    .rev()
                    .take(6)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                lines.push(Line::from(format!("{agent} · {short}:{line_no}  {text}")));
            }
            if hits.is_empty() {
                lines.push(Line::from("（无命中）"));
            }
            lines.push(Line::from(String::new()));
            lines.push(Line::from("Esc 关闭 · Ctrl+G 重新搜索"));
            Paragraph::new(Text::from(lines))
                .block(Block::default().borders(Borders::ALL).title("全局搜索"))
                .wrap(Wrap { trim: false })
        } else if let Some(panel) = &self.agent_panel {
            let mut lines = vec![Line::from(
                "选择 agent（↑/↓ 移动 · Enter 创建 · Esc 关闭）：",
            )];
            for (index, row) in panel.rows.iter().enumerate() {
                let marker = if index == panel.selected { "▶" } else { " " };
                let state = if !row.installed {
                    "未安装".to_string()
                } else if row.protocol == "acp" {
                    // ACP 走 JSON-RPC 后端，与 CLI 会话等价可用；标注便于用户辨识承载方式
                    if row.version.is_empty() {
                        "已安装 · ACP".to_string()
                    } else {
                        format!("{} · ACP", row.version)
                    }
                } else if row.version.is_empty() {
                    "已安装".to_string()
                } else {
                    row.version.clone()
                };
                let desc = if row.description.is_empty() {
                    String::new()
                } else {
                    format!(" · {}", row.description)
                };
                let text = format!("{marker} {} · {state}{desc}", row.id);
                if index == panel.selected {
                    lines.push(Line::styled(
                        text,
                        Style::default()
                            .fg(Color::Black)
                            .bg(Color::Cyan)
                            .add_modifier(Modifier::BOLD),
                    ));
                } else if row.installed {
                    lines.push(Line::from(text));
                } else {
                    lines.push(Line::styled(text, Style::default().fg(Color::DarkGray)));
                }
            }
            lines.push(Line::from(String::new()));
            let cursor = if panel.editing_workspace { "▌" } else { "" };
            let workspace_line = format!("工作区: {}{cursor}", panel.workspace);
            lines.push(if panel.editing_workspace {
                Line::styled(
                    workspace_line,
                    Style::default().fg(Color::Black).bg(Color::White),
                )
            } else {
                Line::from(workspace_line)
            });
            let wt_mark = if panel.worktree { "☑" } else { "☐" };
            lines.push(Line::from(format!(
                "{wt_mark} 独立 git worktree（w 切换，需 git 仓库）"
            )));
            lines.push(Line::from(
                "Tab 切换列表/工作区 · Enter 创建 · r 刷新目录 · Esc 关闭",
            ));
            Paragraph::new(Text::from(lines))
                .block(Block::default().borders(Borders::ALL).title("新建会话"))
                .wrap(Wrap { trim: false })
        } else if let Some(panel) = &self.results_panel {
            let mut lines = vec![Line::from(format!(
                "本次会话成果（{}）：",
                panel.items.len()
            ))];
            if panel.items.is_empty() {
                lines.push(Line::from(
                    "（还没有可识别的成果，测试/构建/文档检查完成后自动汇总）",
                ));
            }
            for (index, (ok, title)) in panel.items.iter().enumerate() {
                let marker = if index == panel.selected { "▶" } else { " " };
                lines.push(Line::from(format!(
                    "{marker} {} {title}",
                    if *ok { "✓" } else { "✗" }
                )));
            }
            lines.push(Line::from(String::new()));
            lines.push(Line::from("E 导出 Markdown · H 导出 HTML · Esc 关闭"));
            Paragraph::new(Text::from(lines))
                .block(Block::default().borders(Borders::ALL).title("成果"))
                .wrap(Wrap { trim: false })
        } else if let Some(panel) = &self.audit_panel {
            let visible = self.visible_audit_lines();
            let title = if panel.filter.is_empty() {
                "统一安全审计（新的在前）：".to_string()
            } else {
                format!(
                    "统一安全审计（新的在前）· 过滤: {}（{}/{}）：",
                    panel.filter,
                    visible.len(),
                    panel.lines.len()
                )
            };
            let mut lines = vec![Line::from(title)];
            if visible.is_empty() {
                lines.push(Line::from(if panel.lines.is_empty() {
                    "（暂无记录）"
                } else {
                    "（无匹配审计）"
                }));
            }
            for item in visible.iter().take(20) {
                lines.push(Line::styled(item.clone(), audit_line_style(item)));
            }
            lines.push(Line::from(String::new()));
            lines.push(Line::from(panel.message.clone()));
            Paragraph::new(Text::from(lines))
                .block(Block::default().borders(Borders::ALL).title("安全审计"))
                .wrap(Wrap { trim: false })
        } else if let Some(panel) = &self.policy_panel {
            let mut lines = vec![Line::from("审批自动通过（工作区前缀）：")];
            if panel.rules.is_empty() {
                lines.push(Line::from("（无规则，所有审批需人工）"));
            }
            for (index, rule) in panel.rules.iter().enumerate() {
                let marker = if index == panel.selected { "▶" } else { " " };
                lines.push(Line::from(format!("{marker} {rule}")));
            }
            lines.push(Line::from(String::new()));
            lines.push(Line::from("最近变更："));
            if panel.history.is_empty() {
                lines.push(Line::from("（暂无）"));
            }
            for item in panel.history.iter().rev().take(5) {
                lines.push(Line::from(item.clone()));
            }
            lines.push(Line::from(String::new()));
            lines.push(Line::from(panel.message.clone()));
            Paragraph::new(Text::from(lines))
                .block(Block::default().borders(Borders::ALL).title("审批策略"))
                .wrap(Wrap { trim: false })
        } else if let Some(panel) = &self.sync_panel {
            let mut lines = vec![Line::from(panel.status.clone()), Line::from(String::new())];
            if panel.peers.is_empty() {
                lines.push(Line::from("（未配对设备）"));
            }
            for peer in &panel.peers {
                lines.push(Line::from(peer.clone()));
            }
            lines.push(Line::from(String::new()));
            lines.push(Line::from(panel.storage.clone()));
            if !panel.endpoints.is_empty() {
                lines.push(Line::from(panel.endpoints.clone()));
            }
            if panel.show_config_detail {
                if panel.config_detail.is_empty() {
                    lines.push(Line::from("（无配置明细）"));
                } else {
                    for line in &panel.config_detail {
                        lines.push(Line::from(line.clone()));
                    }
                }
            }
            lines.push(Line::from(String::new()));
            lines.push(Line::from(panel.message.clone()));
            Paragraph::new(Text::from(lines))
                .block(Block::default().borders(Borders::ALL).title("同步状态"))
                .wrap(Wrap { trim: false })
        } else if let Some(panel) = &self.plugins {
            let visible = self.visible_plugins();
            let title = if panel.filter.is_empty() {
                "插件".to_string()
            } else {
                format!(
                    "插件 · 过滤: {}（{}/{}）",
                    panel.filter,
                    visible.len(),
                    panel.entries.len()
                )
            };
            let mut lines = Vec::new();
            for (index, row) in visible.iter().enumerate() {
                let marker = if index == panel.selected { "▶" } else { " " };
                lines.push(Line::from(format!(
                    "{marker} {}  [{}]  {}",
                    row.id, row.kind, row.status
                )));
            }
            if lines.is_empty() {
                lines.push(Line::from(if panel.entries.is_empty() {
                    "（没有可用插件）"
                } else {
                    "（无匹配插件）"
                }));
            }
            lines.push(Line::from(String::new()));
            lines.push(Line::from(panel.message.clone()));
            Paragraph::new(Text::from(lines))
                .block(Block::default().borders(Borders::ALL).title(title))
                .wrap(Wrap { trim: false })
        } else if let Some(panel) = &self.pairing {
            let mut lines = vec![
                Line::from(format!(
                    "本机公钥: {}",
                    panel.own_pubkey.as_deref().unwrap_or("(未知)")
                )),
                Line::from(String::new()),
            ];
            if let Some(id) = &panel.id {
                lines.push(Line::from(format!("配对 id: {id}")));
            }
            if let Some(code) = &panel.code {
                lines.push(Line::from(format!("短码 SAS: {code}")));
            }
            if !panel.peer.is_empty() {
                lines.push(Line::from(format!("对端公钥: {}", panel.peer)));
            }
            lines.push(Line::from(String::new()));
            lines.push(Line::from(panel.message.clone()));
            Paragraph::new(Text::from(lines))
                .block(Block::default().borders(Borders::ALL).title("设备配对"))
                .wrap(Wrap { trim: false })
        } else {
            Paragraph::new(highlight_text(&self.output_text(), &self.search_query))
                .block(Block::default().borders(Borders::ALL).title(
                    if self.search_query.is_empty() {
                        "Output".to_string()
                    } else {
                        format!(
                            "Output · 搜索: {}（{} 处）",
                            self.search_query,
                            self.search_hit_lines()
                        )
                    },
                ))
                .wrap(Wrap { trim: false })
                .scroll((self.search_scroll_line, 0))
        };
        frame.render_widget(output_body, body[1]);

        // 长时间无输出：agent 可能在自升级/等待网络/卡住。给用户一个可判断的信号，
        // 而不是让界面看起来「什么都没发生」。
        let quiet = self.quiet_suffix();
        let footer = if self.input_mode {
            format!("> {}_", self.input)
        } else if self.raw_mode {
            format!("[RAW] Ctrl+B 退出 · {}", self.status)
        } else if let Some(suffix) = quiet {
            format!("{} {suffix}", self.status_line())
        } else {
            self.status_line()
        };
        let style = if self.needs_attention && !self.input_mode {
            Style::default().bg(Color::Yellow).fg(Color::Black)
        } else {
            Style::default().bg(Color::DarkGray)
        };
        frame.render_widget(Paragraph::new(footer).style(style), chunks[2]);
    }

    /// 无 TTY 快照：用 `TestBackend` 渲染并返回纯文本行。
    pub fn snapshot_lines(&self, width: u16, height: u16) -> std::io::Result<Vec<String>> {
        use ratatui::{Terminal, backend::TestBackend};
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).expect("TestBackend 不可失败");
        terminal
            .draw(|frame| self.render(frame))
            .expect("TestBackend 不可失败");
        let buffer = terminal.backend().buffer();
        let mut lines = Vec::new();
        for y in 0..buffer.area.height {
            let mut line = String::new();
            for x in 0..buffer.area.width {
                line.push_str(buffer[(x, y)].symbol());
            }
            lines.push(line.trim_end().to_string());
        }
        Ok(lines)
    }
}

/// 把文本按搜索词切成高亮 spans（大小写不敏感；空查询返回原文本）。
fn highlight_text(text: &str, query: &str) -> Text<'static> {
    let query = query.trim();
    if query.is_empty() {
        return Text::from(text.to_string());
    }
    let needle = query.to_lowercase();
    let highlight = Style::default()
        .bg(Color::Yellow)
        .fg(Color::Black)
        .add_modifier(Modifier::BOLD);
    let mut lines = Vec::new();
    for line in text.lines() {
        let lower = line.to_lowercase();
        if lower.len() != line.len() {
            lines.push(Line::from(line.to_string()));
            continue;
        }
        let mut spans: Vec<Span> = Vec::new();
        let mut offset = 0;
        while let Some(position) = lower[offset..].find(&needle) {
            let start = offset + position;
            let end = start + needle.len();
            if start > offset {
                spans.push(Span::raw(line[offset..start].to_string()));
            }
            spans.push(Span::styled(line[start..end].to_string(), highlight));
            offset = end;
        }
        if offset < line.len() {
            spans.push(Span::raw(line[offset..].to_string()));
        }
        lines.push(Line::from(spans));
    }
    Text::from(lines)
}

/// 去掉 ANSI 转义序列（CSI / OSC），保留可见文本。
fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' {
            match chars.peek() {
                Some('[') => {
                    chars.next();
                    for next in chars.by_ref() {
                        if next.is_ascii_alphabetic() {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    for next in chars.by_ref() {
                        if next == '\u{7}' {
                            break;
                        }
                    }
                }
                _ => {}
            }
            continue;
        }
        out.push(ch);
    }
    out
}

/// 识别交互式 CLI 的前置提示（中英文），返回给用户的操作提示。
///
/// 与桌面共用 `chorus_core::prompt`：CLI 输出常把单词拆开并插入光标移动序列，
/// 登录链接还会被终端宽度折行 —— 这些都收敛在共享实现里，避免两端行为漂移。
fn detect_prompt_hint(text: &str) -> Option<String> {
    // 快路径：`output_text()` 是终端仿真器渲染出的**纯文本**（没有 ESC 序列），
    // `strip_ansi` 只是白白重建一遍 String（实测占 detect 的一半：90µs → 49µs）。
    // 只有确实含 ESC 时（别的调用方/测试传入原始流）才走 strip。
    if text.contains('\u{1b}') {
        chorus_core::prompt::detect_hint(&strip_ansi(text))
    } else {
        chorus_core::prompt::detect_hint(text)
    }
}

/// 把按键编码为终端字节（原始按键转发用）。
pub fn encode_key(key: &KeyEvent) -> Option<Vec<u8>> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    match key.code {
        KeyCode::Char(c) => {
            let mut out = Vec::new();
            if alt {
                out.push(0x1b);
            }
            if ctrl {
                let lower = c.to_ascii_lowercase();
                if lower.is_ascii_lowercase() {
                    return Some(vec![(lower as u8) & 0x1f]);
                }
            }
            let mut buf = [0u8; 4];
            out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            Some(out)
        }
        KeyCode::Enter => Some(vec![b'\r']),
        KeyCode::Tab => Some(vec![b'\t']),
        KeyCode::BackTab => Some(b"\x1b[Z".to_vec()),
        KeyCode::Backspace => Some(vec![0x7f]),
        KeyCode::Esc => Some(vec![0x1b]),
        KeyCode::Up => Some(b"\x1b[A".to_vec()),
        KeyCode::Down => Some(b"\x1b[B".to_vec()),
        KeyCode::Right => Some(b"\x1b[C".to_vec()),
        KeyCode::Left => Some(b"\x1b[D".to_vec()),
        KeyCode::Home => Some(b"\x1b[H".to_vec()),
        KeyCode::End => Some(b"\x1b[F".to_vec()),
        KeyCode::PageUp => Some(b"\x1b[5~".to_vec()),
        KeyCode::PageDown => Some(b"\x1b[6~".to_vec()),
        KeyCode::Delete => Some(b"\x1b[3~".to_vec()),
        KeyCode::Insert => Some(b"\x1b[2~".to_vec()),
        KeyCode::F(n) => Some(format!("\x1b[{}~", 10 + n).into_bytes()),
        _ => None,
    }
}

trait Bold {
    fn bold(self) -> ratatui::text::Span<'static>;
}

impl Bold for &'static str {
    fn bold(self) -> ratatui::text::Span<'static> {
        ratatui::text::Span::styled(self, Style::default().add_modifier(Modifier::BOLD))
    }
}

// 相对时间统一走 chorus_proto::age_label（两端一致）

#[cfg(test)]
mod agent_panel_tests {
    use super::{AgentRow, App};

    #[test]
    fn agent_panel_appends_shell_and_wraps_selection() {
        let mut app = App::new("/tmp/chorus.sock".into(), Vec::new(), 0);
        app.open_agents(vec![AgentRow {
            id: "claude-code".into(),
            program: "claude".into(),
            installed: true,
            protocol: "cli".into(),
            version: "2.1.318".into(),
            description: String::new(),
        }]);
        let panel = app.agent_panel.as_ref().expect("panel");
        assert_eq!(panel.rows.len(), 2, "应自动追加 shell 行");
        assert_eq!(panel.rows[1].id, "shell");
        app.agent_move(-1);
        assert_eq!(app.agent_panel.as_ref().unwrap().selected, 1);
        app.agent_move(1);
        assert_eq!(app.agent_panel.as_ref().unwrap().selected, 0);
        assert_eq!(
            app.selected_agent().map(|row| row.program),
            Some("claude".into())
        );
    }
}

#[cfg(test)]
mod audit_style_tests {
    use super::audit_line_style;

    #[test]
    fn audit_style_distinguishes_outcomes() {
        let green = audit_line_style("plugin  approve  acme.net");
        let red = audit_line_style("plugin  deny  acme.net");
        let yellow = audit_line_style("vault  rotate  master-key");
        assert_eq!(green.fg, Some(ratatui::style::Color::Green));
        assert_eq!(red.fg, Some(ratatui::style::Color::Red));
        assert_eq!(yellow.fg, Some(ratatui::style::Color::Yellow));
        assert_eq!(audit_line_style("other  op  x").fg, None);
    }
}

#[cfg(test)]
mod search_tests {
    use super::{App, highlight_text};
    use chorus_proto::{Event, EventRecord};
    use serde_bytes::ByteBuf;

    #[test]
    fn highlight_text_marks_matches() {
        let text = highlight_text("cargo test\nother line\nCargo TEST", "cargo test");
        assert_eq!(text.lines.len(), 3);
        let spans = &text.lines[2].spans;
        assert!(
            spans
                .iter()
                .any(|span| span.style.bg == Some(ratatui::style::Color::Yellow))
        );
        assert_eq!(spans.len(), 1, "整行命中应只有一个高亮 span: {spans:?}");
    }

    #[test]
    fn empty_query_keeps_plain_text() {
        let text = highlight_text("hello", "");
        assert_eq!(text.lines.len(), 1);
        assert!(
            text.lines[0]
                .spans
                .iter()
                .all(|span| span.style.bg.is_none())
        );
    }

    #[test]
    fn search_jump_cycles_and_sets_scroll() {
        let mut app = App::new("/tmp/d.sock".into(), Vec::new(), 0);
        app.apply(&EventRecord {
            seq: 1,
            ts_ms: 0,
            event: Event::PtyChunk {
                seq: 1,
                data: ByteBuf::from(b"hit one\nmiss\nhit two\nmiss\nhit three\n".to_vec()),
            },
        });
        app.search_query = "hit".into();
        assert_eq!(app.search_hit_indices(), vec![0, 2, 4]);
        app.search_jump(1);
        assert_eq!(app.search_hit_index, 1);
        assert_eq!(app.search_scroll_line, 2);
        app.search_jump(1);
        app.search_jump(1);
        assert_eq!(app.search_hit_index, 0, "越界应回环");
        app.search_jump(-1);
        assert_eq!(app.search_hit_index, 2);
    }

    #[test]
    fn search_hit_lines_counts_matching_lines() {
        let mut app = App::new("/tmp/d.sock".into(), Vec::new(), 0);
        app.apply(&EventRecord {
            seq: 1,
            ts_ms: 0,
            event: Event::PtyChunk {
                seq: 1,
                data: ByteBuf::from(b"cargo test ok\nhello\nCARGO TEST again\n".to_vec()),
            },
        });
        app.search_query = "cargo test".into();
        assert_eq!(app.search_hit_lines(), 2);
        app.search_query.clear();
        assert_eq!(app.search_hit_lines(), 0);
    }
}

#[cfg(test)]
mod results_tests {
    use super::App;

    #[test]
    fn results_panel_opens_and_moves() {
        let mut app = App::new("/tmp/d.sock".into(), Vec::new(), 0);
        app.open_results(vec![(true, "测试通过".into()), (false, "构建失败".into())]);
        assert_eq!(app.results_panel.as_ref().map(|p| p.items.len()), Some(2));
        app.results_move(-1);
        assert_eq!(app.results_panel.as_ref().map(|p| p.selected), Some(0));
        app.results_move(1);
        app.results_move(1);
        assert_eq!(app.results_panel.as_ref().map(|p| p.selected), Some(1));
        app.close_results();
        assert!(app.results_panel.is_none());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chorus_proto::EventRecord;
    use serde_bytes::ByteBuf;

    fn row(id: &str) -> SessionRow {
        SessionRow {
            id: id.to_string(),
            agent: "demo-agent".into(),
            workspace: "/tmp/workspace".into(),
            pid: 42,
            exit_code: None,
            interrupted: false,
            created_ms: 0,
        }
    }

    fn chunk(seq: u64, text: &str) -> EventRecord {
        EventRecord {
            seq,
            ts_ms: 0,
            event: Event::PtyChunk {
                seq,
                data: ByteBuf::from(text.as_bytes().to_vec()),
            },
        }
    }

    #[test]
    fn emulator_answers_queries_from_chunks() {
        let mut app = App::new("/tmp/chorus.sock".into(), vec![row("s1")], 0);
        let replies = app.apply(&chunk(1, "\x1b[5n"));
        assert_eq!(replies, b"\x1b[0n".to_vec());
    }

    #[test]
    fn screen_rendering_resolves_cursor_sequences() {
        let mut app = App::new("/tmp/chorus.sock".into(), vec![row("s1")], 0);
        app.apply(&chunk(1, "\x1b[2Ghello\x1b[10Gworld"));
        let text = app.output_text();
        assert!(text.contains("hello"), "text={text:?}");
        assert!(!text.contains('\u{1b}'), "不应残留控制序列: {text:?}");
    }

    /// detect_prompt_hint 的纯文本快路径不能把「带 ANSI 的原文」也当纯文本：
    /// 含 ESC 时仍要 strip 后再检测（否则被光标序列拆开的提示词会漏检）。
    #[test]
    fn detect_prompt_hint_strips_ansi_when_present() {
        // 提示词被光标移动序列拆开（模拟 CLI 输出）
        let with_ansi = "Do you tr\x1b[1Gust this fo\x1b[2Glder?";
        let plain = "Do you trust this folder?";
        assert!(
            detect_prompt_hint(with_ansi).is_some(),
            "带 ANSI 的信任提示应被检出"
        );
        assert!(detect_prompt_hint(plain).is_some(), "纯文本也应被检出");
        assert!(detect_prompt_hint("hello world").is_none());
    }

    /// `output_text()` 带世代缓存：同一世代重复读相同；新输出后必须变。
    #[test]
    fn output_text_cache_invalidates_when_screen_changes() {
        let mut app = App::new("/tmp/chorus.sock".into(), vec![row("s1")], 0);
        app.apply(&chunk(1, "first-line\n"));
        let a = app.output_text();
        assert!(a.contains("first-line"), "text={a:?}");
        assert_eq!(app.output_text(), a, "同世代重复读应一致");
        app.apply(&chunk(2, "second-line\n"));
        let b = app.output_text();
        assert!(b.contains("second-line"), "新输出必须立刻可见: {b:?}");
        // 清空屏幕后缓存也必须失效
        app.clear_output();
        assert!(
            !app.output_text().contains("second-line"),
            "clear_output 后不应有旧屏幕"
        );
    }

    #[test]
    fn encodes_special_and_ctrl_keys() {
        use crossterm::event::{KeyEventKind, KeyEventState};
        let key = |code, modifiers| KeyEvent {
            code,
            modifiers,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        };
        assert_eq!(
            encode_key(&key(KeyCode::Up, KeyModifiers::NONE)),
            Some(b"\x1b[A".to_vec())
        );
        assert_eq!(
            encode_key(&key(KeyCode::Enter, KeyModifiers::NONE)),
            Some(b"\r".to_vec())
        );
        assert_eq!(
            encode_key(&key(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            Some(vec![0x03])
        );
        assert_eq!(
            encode_key(&key(KeyCode::Char('a'), KeyModifiers::NONE)),
            Some(b"a".to_vec())
        );
    }

    #[test]
    fn snapshot_renders_session_and_output() {
        let mut app = App::new("/tmp/chorus.sock".into(), vec![row("s1")], 0);
        app.apply(&chunk(1, "hello from chorus\n"));
        let lines = app.snapshot_lines(90, 24).expect("snapshot");
        let joined = lines.join("\n");
        assert!(joined.contains("s1"), "应显示会话 id:\n{joined}");
        assert!(joined.contains("demo-agent"), "应显示 agent:\n{joined}");
        assert!(
            joined.contains("hello from chorus"),
            "应显示输出:\n{joined}"
        );
        assert!(joined.contains("Sessions"), "应有会话面板标题:\n{joined}");
        assert!(joined.contains("Output"), "应有输出面板标题:\n{joined}");
    }

    #[test]
    fn exit_event_stops_running_and_updates_status() {
        let mut app = App::new("/tmp/chorus.sock".into(), vec![row("s1")], 0);
        app.apply(&EventRecord {
            seq: 2,
            ts_ms: 0,
            event: Event::SessionExited {
                session: "s1".into(),
                code: 7,
            },
        });
        assert!(!app.running);
        assert!(app.status.contains("7"), "status={}", app.status);
    }

    #[test]
    fn input_mode_edits_and_renders() {
        let mut app = App::new("/tmp/chorus.sock".into(), vec![row("s1")], 0);
        app.begin_input();
        for ch in "ls -la".chars() {
            app.push_char(ch);
        }
        app.backspace();
        let lines = app.snapshot_lines(90, 24).expect("snapshot");
        let joined = lines.join("\n");
        assert!(joined.contains("> ls -l"), "输入行应渲染:\n{joined}");
        assert_eq!(app.take_input(), "ls -l");
        assert!(!app.input_mode);
    }

    #[test]
    fn detects_trust_and_login_prompts() {
        let mut app = App::new("/tmp/chorus.sock".into(), vec![row("s1")], 0);
        app.apply(&chunk(1, "Quick safety check: do you trust this folder?"));
        assert!(app.needs_attention);
        assert!(app.status.contains("信任"), "status={}", app.status);
        app.clear_attention();
        assert!(!app.needs_attention);
        app.apply(&chunk(2, "Select login method: 1) browser"));
        assert!(app.needs_attention);
        assert!(app.status.contains("登录"), "status={}", app.status);
    }

    /// `login_url()` 的结果按 output 版本缓存：同一份输出重复调用不再重算，
    /// 输出变了（新 PtyChunk / seed_screen / clear_output）必须失效 ——
    /// 否则新出现的登录链接永远显示不出来。
    #[test]
    fn login_url_cache_invalidates_when_output_changes() {
        let mut app = App::new("/tmp/chorus.sock".into(), vec![row("s1")], 0);
        assert!(app.login_url().is_none(), "空输出没有链接");
        let url1 = "https://example.com/auth/login?code=abc1234567890";
        app.apply(&chunk(1, url1));
        assert_eq!(app.login_url().as_deref(), Some(url1), "新输出要能看见链接");
        // 再读一次应命中缓存（值相同）
        assert_eq!(app.login_url().as_deref(), Some(url1));
        // 新输出带另一个更长的登录链接 → 缓存必须失效
        let url2 = "https://example.com/auth/login?code=abcdefghijklmnopqrstuvwxyz";
        app.apply(&chunk(2, &format!("\n{url2}\n")));
        // 屏幕文本会把相邻两行拼成一个 URL（没有分隔），所以断言「包含新串」而不是相等。
        let after = app.login_url().unwrap_or_default();
        assert!(after.contains(url2), "输出变了缓存必须失效: {after}");
        // clear_output 后必须失效
        app.clear_output();
        assert!(app.login_url().is_none(), "清空输出后不应还留着旧链接");
    }

    #[test]
    fn approval_detail_is_split_from_status_line() {
        let mut app = App::new("/tmp/chorus.sock".into(), vec![row("s1")], 0);
        app.apply(&EventRecord {
            seq: 1,
            ts_ms: 0,
            event: chorus_proto::Event::ApprovalRequested {
                session: "s1".into(),
                reason: "claude-acp 请求执行工具: Write /tmp/a.txt".into(),
                detail: "新增 /tmp/a.txt（0 → 2 行）\n+ one\n+ two\ntool=Write id=0".into(),
            },
        });
        // 状态栏只放摘要，不能把整个 diff 挤进一行
        assert!(
            app.status.contains("新增 /tmp/a.txt"),
            "status={}",
            app.status
        );
        assert!(
            !app.status.contains("+ one"),
            "状态栏不应包含 diff 行: {}",
            app.status
        );
        // 完整 detail 单独保存，供 d 键展开
        let detail = app.approval_detail.clone().expect("应保存完整改动说明");
        assert!(detail.contains("+ one") && detail.contains("+ two"));
        // d 键切换面板
        assert!(!app.show_approval_detail);
        app.toggle_approval_detail();
        assert!(app.show_approval_detail);
        app.toggle_approval_detail();
        assert!(!app.show_approval_detail);
        // 审批结论后清空
        app.apply(&EventRecord {
            seq: 2,
            ts_ms: 0,
            event: chorus_proto::Event::ApprovalResolved {
                session: "s1".into(),
                approved: true,
            },
        });
        assert!(app.approval_detail.is_none(), "审批后应清空改动说明");
    }

    #[test]
    fn silence_uses_event_timestamp_not_local_receive_time() {
        let mut app = App::new("/tmp/chorus.sock".into(), vec![row("s1")], 0);
        // 模拟「订阅回放」：事件本身发生在 10 分钟前，但此刻才收到
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let mut old = chunk(1, "old output");
        old.ts_ms = now_ms - 600_000;
        app.apply(&old);
        // 关键：不能因为「刚刚收到」就认为 agent 刚有输出
        let secs = app.silent_secs().expect("应有静默时长");
        assert!(
            secs >= 590,
            "静默时长应按事件时间戳算（约 600s），实际 {secs}s"
        );
        let suffix = app.quiet_suffix().expect("应提示卡住");
        assert!(suffix.contains("可能已卡住"), "suffix={suffix}");
    }

    #[test]
    fn fresh_output_clears_silence() {
        let mut app = App::new("/tmp/chorus.sock".into(), vec![row("s1")], 0);
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let mut fresh = chunk(1, "fresh");
        fresh.ts_ms = now_ms;
        app.apply(&fresh);
        assert!(app.silent_secs().unwrap_or(999) < 5, "刚有输出不应报静默");
        assert!(app.quiet_suffix().is_none());
    }

    #[test]
    fn quiet_indicator_appears_after_long_silence() {
        let mut app = App::new("/tmp/chorus.sock".into(), vec![row("s1")], 0);
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let mut fresh = chunk(1, "start\n");
        fresh.ts_ms = now_ms;
        app.apply(&fresh);
        // 刚有输出：不应提示
        assert!(app.quiet_suffix().is_none(), "刚有输出不应提示静默");
        // 伪造 30s 前的最后一次输出
        let mut stale = chunk(2, "old\n");
        stale.ts_ms = now_ms - 30_000;
        app.apply(&stale);
        let suffix = app.quiet_suffix().expect("应有静默提示");
        assert!(suffix.contains("静默"), "suffix={suffix}");
    }

    #[test]
    fn clears_prompt_hint_once_prompt_leaves_screen() {
        let mut app = App::new("/tmp/chorus.sock".into(), vec![row("s1")], 0);
        app.apply(&chunk(1, "Quick safety check: do you trust this folder?"));
        assert!(app.needs_attention);
        // 用户在真实 CLI 里确认后，屏幕换成了 REPL（信任页被覆盖）
        app.apply(&chunk(
            2,
            "\u{1b}[2J\u{1b}[H❯ \nClaude Code v2.1.318\nready\n",
        ));
        assert!(
            !app.needs_attention,
            "信任页已离开屏幕，状态应清除；实际 status={}",
            app.status
        );
        assert!(!app.status.contains("信任"), "status={}", app.status);
    }

    #[test]
    fn detects_prompt_split_by_control_sequences() {
        let mut app = App::new("/tmp/chorus.sock".into(), vec![row("s1")], 0);
        app.apply(&chunk(
            1,
            "Quick\u{1b}[13Gsafety\u{1b}[20Gcheck: do you\u{1b}[30Gtrust this folder?",
        ));
        assert!(app.needs_attention, "应识别被控制序列拆开的提示");
        assert!(app.status.contains("信任"), "status={}", app.status);
        // 渲染文本不应包含 ANSI 序列
        assert!(!app.output_text().contains('\u{1b}'));
        let lines = app.snapshot_lines(100, 30).expect("snapshot");
        let joined = lines.join("\n");
        assert!(joined.contains("Quick"), "joined={joined}");
    }

    #[test]
    fn policy_panel_lists_and_selects_rules() {
        let mut app = App::new("/tmp/chorus.sock".into(), vec![row("s1")], 0);
        app.open_policy(
            vec!["/tmp/a".into(), "/tmp/b".into()],
            vec![r#"{"action":"allow","workspace":"/tmp/a","ts_ms":1}"#.into()],
        );
        assert_eq!(app.selected_policy().as_deref(), Some("/tmp/a"));
        // 中日韩字符在 TestBackend 中按宽度渲染会插入空格，断言前去掉空格
        let rendered = app
            .snapshot_lines(120, 40)
            .expect("snapshot")
            .join("")
            .replace(' ', "");
        assert!(rendered.contains("最近变更"), "rendered={rendered}");
        assert!(rendered.contains("/tmp/a"), "rendered={rendered}");
        app.policy_move(1);
        assert_eq!(app.selected_policy().as_deref(), Some("/tmp/b"));
        app.policy_move(5);
        assert_eq!(app.selected_policy().as_deref(), Some("/tmp/b"));
        app.close_policy();
        assert!(app.policy_panel.is_none());
    }

    #[test]
    fn audit_panel_renders_entries() {
        let mut app = App::new("/tmp/chorus.sock".into(), vec![row("s1")], 0);
        app.open_audit(vec![
            format_audit_entry(
                &serde_json::json!({"source":"policy","action":"allow","detail":"/tmp/w"}),
            ),
            format_audit_entry(
                &serde_json::json!({"source":"vault","action":"rotate","detail":"version=2"}),
            ),
        ]);
        assert!(app.audit_panel.is_some());
        let rendered = app
            .snapshot_lines(120, 40)
            .expect("snapshot")
            .join("")
            .replace(' ', "");
        assert!(rendered.contains("统一安全审计"), "rendered={rendered}");
        assert!(rendered.contains("policy"), "rendered={rendered}");
        assert!(rendered.contains("vault"), "rendered={rendered}");
        app.update_audit(vec![]);
        assert!(app.audit_panel.as_ref().is_some_and(|p| p.lines.is_empty()));
        app.close_audit();
        assert!(app.audit_panel.is_none());
    }

    #[test]
    fn audit_panel_cycles_time_window() {
        let mut app = App::new("/tmp/chorus.sock".into(), vec![row("s1")], 0);
        app.open_audit(vec![]);
        let before = app.audit_since_ms();
        assert!(before.is_none());
        app.cycle_audit_window();
        let one_hour = app.audit_since_ms().expect("1h");
        assert!(one_hour <= before.unwrap_or(u64::MAX));
        assert!(
            app.audit_panel
                .as_ref()
                .unwrap()
                .message
                .contains("窗口: 1h")
        );
        app.cycle_audit_window();
        assert!(
            app.audit_panel
                .as_ref()
                .unwrap()
                .message
                .contains("窗口: 24h")
        );
        app.cycle_audit_window();
        assert!(
            app.audit_panel
                .as_ref()
                .unwrap()
                .message
                .contains("窗口: 7d")
        );
        app.cycle_audit_window();
        assert!(app.audit_since_ms().is_none());
        assert!(
            app.audit_panel
                .as_ref()
                .unwrap()
                .message
                .contains("窗口: 全部")
        );
    }

    #[test]
    fn audit_panel_cycles_source_filter() {
        let mut app = App::new("/tmp/chorus.sock".into(), vec![row("s1")], 0);
        app.open_audit(vec![]);
        assert_eq!(app.cycle_audit_source().as_deref(), Some("policy"));
        assert_eq!(app.cycle_audit_source().as_deref(), Some("vault"));
        assert_eq!(app.cycle_audit_source().as_deref(), Some("plugin"));
        assert_eq!(app.cycle_audit_source(), None);
        let rendered = app
            .snapshot_lines(120, 20)
            .expect("snapshot")
            .join("")
            .replace(' ', "");
        assert!(rendered.contains("来源:全部"), "rendered={rendered}");
    }

    #[test]
    fn policy_history_line_is_formatted() {
        let line = r#"{"ts_ms":1234,"action":"allow","workspace":"/tmp/workspace"}"#;
        let formatted = format_policy_history(line);
        assert!(formatted.contains("allow"));
        assert!(formatted.contains("/tmp/workspace"));
        assert_eq!(format_policy_history("garbage"), "garbage");
    }

    #[test]
    fn approval_events_update_attention_state() {
        let mut app = App::new("/tmp/chorus.sock".into(), vec![row("s1")], 0);
        let request = EventRecord {
            seq: 1,
            ts_ms: 0,
            event: Event::ApprovalRequested {
                session: "s1".into(),
                reason: "write outside workspace".into(),
                detail: "rm -rf /tmp/x".into(),
            },
        };
        app.apply(&request);
        assert!(app.needs_attention);
        assert_eq!(app.pending_approval.as_deref(), Some("s1"));
        assert!(app.status.contains("需审批"));
        let resolved = EventRecord {
            seq: 2,
            ts_ms: 0,
            event: Event::ApprovalResolved {
                session: "s1".into(),
                approved: true,
            },
        };
        app.apply(&resolved);
        assert!(!app.needs_attention);
        assert!(app.pending_approval.is_none());
        assert!(app.status.contains("通过"));
    }

    #[test]
    fn resize_event_updates_emulator_size() {
        let mut app = App::new("/tmp/chorus.sock".into(), vec![row("s1")], 0);
        let record = EventRecord {
            seq: 1,
            ts_ms: 0,
            event: Event::SessionResized {
                session: "s1".into(),
                rows: 30,
                cols: 100,
            },
        };
        app.apply(&record);
        assert_eq!(app.emulator.size(), (30, 100));
    }

    #[test]
    fn interrupted_session_marks_and_can_be_selected() {
        let mut app = App::new("/tmp/chorus.sock".into(), vec![row("s1")], 0);
        assert!(!app.selected_interrupted());
        let mut interrupted = row("s2");
        interrupted.interrupted = true;
        app.replace_sessions(vec![interrupted, row("s3")], "s3");
        assert_eq!(app.selected, 1);
        assert_eq!(app.active.as_deref(), Some("s3"));
        assert!(!app.selected_interrupted());
        app.replace_sessions(
            vec![row("s4"), {
                let mut row = row("s5");
                row.interrupted = true;
                row
            }],
            "s5",
        );
        assert!(app.selected_interrupted());
    }

    #[test]
    fn pairing_panel_renders_pubkey_and_sas() {
        let mut app = App::new("/tmp/chorus.sock".into(), vec![row("s1")], 0);
        app.open_pairing(Some("aabbccdd".into()));
        app.begin_pairing_input();
        for ch in "peer-key".chars() {
            app.push_char(ch);
        }
        assert_eq!(app.take_input(), "peer-key");
        assert_eq!(app.input_target, InputTarget::PairingPeer);
        app.pairing_initiated("p1".into(), "123456".into());
        let lines = app.snapshot_lines(100, 30).expect("snapshot");
        let joined = lines.join("\n");
        assert!(joined.contains("aabbccdd"), "应显示本机公钥:\n{joined}");
        assert!(joined.contains("123456"), "应显示 SAS:\n{joined}");
        assert!(joined.contains("P1") || joined.contains("p1"));
        assert!(joined.replace(' ', "").contains("设备配对"));
    }

    #[test]
    fn plugin_filter_narrows_visible_rows() {
        let mut app = App::new("/tmp/chorus.sock".into(), vec![], 0);
        app.open_plugins(vec![
            PluginRow {
                id: "net.plugin".into(),
                kind: "wasm".into(),
                status: "ready".into(),
            },
            PluginRow {
                id: "fs.plugin".into(),
                kind: "native".into(),
                status: "error".into(),
            },
        ]);
        assert_eq!(app.visible_plugins().len(), 2);
        app.begin_plugin_filter();
        for ch in "native".chars() {
            app.push_plugin_filter_char(ch);
        }
        assert_eq!(app.visible_plugins().len(), 1);
        assert_eq!(app.selected_plugin().as_deref(), Some("fs.plugin"));
        app.commit_plugin_filter();
        assert!(!app.plugins.as_ref().unwrap().filter_mode);
        app.clear_plugin_filter();
        assert_eq!(app.visible_plugins().len(), 2);
    }

    #[test]
    fn session_filter_narrows_visible_rows() {
        let mut app = App::new("/tmp/chorus.sock".into(), vec![row("s1"), row("s2")], 0);
        assert_eq!(app.visible_sessions().len(), 2);
        app.begin_filter();
        for ch in "s1".chars() {
            app.push_filter_char(ch);
        }
        assert_eq!(app.visible_sessions().len(), 1);
        assert_eq!(app.visible_sessions()[0].id, "s1");
        app.pop_filter_char();
        app.commit_filter();
        assert!(!app.filter_mode);
        assert_eq!(app.session_filter, "s");
        app.clear_filter();
        assert!(app.session_filter.is_empty());
        assert_eq!(app.visible_sessions().len(), 2);
    }

    #[test]
    fn sync_panel_shows_status_and_peers() {
        let mut app = App::new("/tmp/chorus.sock".into(), vec![row("s1")], 0);
        app.open_sync(
            "保险库版本 3 · 凭据 2 条 · 冲突 0 · epoch 1".into(),
            vec!["pub1234567890… @127.0.0.1:9000 epoch=1".into()],
            "存储: sessions=2 · 24 KiB · 数据目录 1.2 MiB".into(),
            "监听: socket=/tmp/x.sock".into(),
        );
        let lines = app.snapshot_lines(100, 30).expect("snapshot");
        let joined = lines.join("\n").replace(' ', "");
        assert!(joined.contains("保险库版本3"), "{joined}");
        assert!(joined.contains("epoch1"), "{joined}");
        assert!(joined.contains("同步状态"), "{joined}");
        app.set_sync_message("轮换完成");
        assert!(
            app.sync_panel
                .as_ref()
                .unwrap()
                .message
                .contains("轮换完成")
        );
    }

    #[test]
    fn plugin_panel_lists_and_moves_selection() {
        let mut app = App::new("/tmp/chorus.sock".into(), vec![row("s1")], 0);
        app.open_plugins(vec![
            PluginRow {
                id: "good.net".into(),
                kind: "wasm".into(),
                status: "ready".into(),
            },
            PluginRow {
                id: "native.echo".into(),
                kind: "native".into(),
                status: "ready".into(),
            },
        ]);
        assert_eq!(app.selected_plugin().as_deref(), Some("good.net"));
        app.plugins_move(1);
        assert_eq!(app.selected_plugin().as_deref(), Some("native.echo"));
        app.plugins_move(5);
        assert_eq!(app.selected_plugin().as_deref(), Some("native.echo"));
        let lines = app.snapshot_lines(100, 30).expect("snapshot");
        let joined = lines.join("\n").replace(' ', "");
        assert!(joined.contains("good.net"), "{joined}");
        assert!(joined.contains("native.echo"));
        assert!(joined.contains("插件"));
    }

    #[test]
    fn seed_screen_fills_emulator_from_snapshot() {
        let mut app = App::new("/tmp/chorus.sock".into(), vec![row("s1")], 0);
        app.seed_screen("line-1 from snapshot\r\nline-2 from snapshot");
        let text = app.output_text();
        assert!(text.contains("line-1 from snapshot"), "text={text:?}");
        assert!(app.status.contains("快照"), "status={}", app.status);
        assert!(!app.needs_attention);
    }

    #[test]
    fn output_buffer_is_bounded() {
        let mut app = App::new("/tmp/chorus.sock".into(), vec![row("s1")], 0);
        for seq in 1..=200 {
            app.apply(&chunk(seq, &"x".repeat(1000)));
        }
        assert!(
            app.output.len() <= MAX_OUTPUT,
            "output={}",
            app.output.len()
        );
    }
}
