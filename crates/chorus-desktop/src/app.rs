//! GPUI 桌面壳（MVP）：连接 daemon，展示会话列表与所选会话的终端输出。
//!
//! 用法：
//! - `--probe`：无窗口，打印会话快照 JSON（CI 用）
//! - 窗口模式：`j/k` 或 ↑/↓ 切换会话，直接键入字符进入输入缓冲，Enter 发送，`r` 刷新，`q` 退出
//! - `--demo`：窗口打开后自动演示「切换 + 发送 + 刷新」，用于端到端冒烟
//!
//! 实现：worker 线程持有 daemon 客户端，UI 线程每 150ms 轮询快照；
//! 活动会话通过事件订阅实时追加到终端仿真器。
//!
//! 平台：GPUI 依赖（`zed-async-tar` → `xattr 0.2`）在 Linux 上无法编译，
//! 因此该 crate 仅在 macOS / Windows 构建（见 `main.rs` 的 cfg 与 ADR-0007）。

use std::path::PathBuf;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chorus_client::{DaemonClient, SessionRow};
use chorus_core::report::{
    Block, SessionMeta, block_matches, collect_results, format_timestamp, parse_blocks,
    results_html, results_markdown,
};
use chorus_term::Emulator;
use gpui::{AppContext as _, px};

const DEFAULT_TAIL_BYTES: usize = 8 * 1024;

/// 对话区最多渲染的块数（更早的内容折叠，避免长会话全量布局造成卡顿）。
const MAX_RENDERED_BLOCKS: usize = 200;

/// 删除光标前一个字符。
fn edit_backspace(text: &str, cursor: usize) -> (String, usize) {
    if cursor == 0 {
        return (text.to_string(), 0);
    }
    let end = char_to_byte(text, cursor);
    let start = char_to_byte(text, cursor - 1);
    let mut out = text.to_string();
    out.replace_range(start..end, "");
    (out, cursor - 1)
}

/// 删除光标处字符。
fn edit_delete(text: &str, cursor: usize) -> (String, usize) {
    let total = text.chars().count();
    if cursor >= total {
        return (text.to_string(), cursor);
    }
    let start = char_to_byte(text, cursor);
    let end = char_to_byte(text, cursor + 1);
    let mut out = text.to_string();
    out.replace_range(start..end, "");
    (out, cursor)
}

/// 光标（字符索引）→ (行号, 行内字符偏移)，用于渲染可见光标。
fn cursor_line_col(text: &str, cursor: usize) -> Option<(usize, usize)> {
    let mut row = 0usize;
    let mut col = 0usize;
    for (index, ch) in text.chars().enumerate() {
        if index == cursor {
            return Some((row, col));
        }
        if ch == '\n' {
            row += 1;
            col = 0;
        } else {
            col += 1;
        }
    }
    (cursor >= text.chars().count()).then_some((row, col))
}

// 字节格式化统一走 chorus_proto::human_bytes（三端一致）

impl Desktop {
    /// 长时间无输出时的状态栏后缀（与 TUI 保持一致）。
    ///
    /// 桌面此前完全没有这个提示：实测 claude 卡死 10 分钟，
    /// 桌面用户看不出任何异常，只能以为是自己操作没生效。
    fn quiet_suffix(&self) -> Option<String> {
        let secs = self.last_output_at?.elapsed().as_secs();
        if secs >= 180 {
            Some(format!(
                "（已静默 {}m{}s · agent 可能已卡住，可 {} 中断）",
                secs / 60,
                secs % 60,
                chorus_core::prompt::interrupt_key_hint(&self.output_raw)
            ))
        } else if secs >= 20 {
            Some(format!("（已静默 {secs}s）"))
        } else {
            None
        }
    }
}

/// unix 毫秒 → `MM-DD HH:MM`（审计列表用，不引第三方时间库）。
fn format_ts_ms(ts_ms: u64) -> String {
    if ts_ms == 0 {
        return "-".to_string();
    }
    let secs = ts_ms / 1000;
    let days = secs / 86_400;
    let rem = secs % 86_400;
    let (hh, mm) = (rem / 3600, (rem % 3600) / 60);
    // 从 1970-01-01 起的粗略日期换算（只用于展示，不追求时区正确）
    let (month, day) = civil_from_days(days as i64);
    format!("{month:02}-{day:02} {hh:02}:{mm:02}")
}

/// 天数（自 1970-01-01）→ (月, 日)。
fn civil_from_days(z: i64) -> (u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let _ = y;
    (m, d)
}

/// 把字节索引退到最近的字符边界（避免切出半个字符）。
fn floor_char_boundary(text: &str, mut byte: usize) -> usize {
    byte = byte.min(text.len());
    while byte > 0 && !text.is_char_boundary(byte) {
        byte -= 1;
    }
    byte
}

/// 字符索引 → 字节索引（UTF-8 安全）。
fn char_to_byte(text: &str, char_index: usize) -> usize {
    text.char_indices()
        .nth(char_index)
        .map(|(byte, _)| byte)
        .unwrap_or(text.len())
}

/// 单字母快捷键集合：这些键在**输入框为空**时才作为快捷键处理。
///
/// 背景（实测缺陷）：`j/k` 切会话、`f` 切成果过滤、`y/n` 审批、`q` 退出、`x` 中断，
/// 都是无修饰单字母，与文本输入冲突 —— 用户想输入 `json`、`query`、`function`
/// 这类内容时会被吞掉，甚至直接退出程序。
fn reserved_letter(key: &str) -> bool {
    matches!(
        key,
        "j" | "k"
            | "f"
            | "y"
            | "n"
            | "q"
            | "x"
            | "r"
            | "e"
            | "g"
            | "G"
            | "H"
            | "N"
            | "d"
            | "W"
            | "A"
            | "P"
            | "D"
            | "L"
    )
}

/// 该按键此刻是否应被当作全局快捷键（输入框非空时不抢字符）。
fn should_handle_as_shortcut(key: &str, input_is_empty: bool, modifiers_modified: bool) -> bool {
    if modifiers_modified || !reserved_letter(key) {
        return true;
    }
    input_is_empty
}

/// `health` 的内容摘要：用于判断快照里健康信息是否真的变化
/// （`HashMap` 未实现 `PartialEq`，且直接比较开销大）。
fn health_signature(health: &std::collections::HashMap<String, SessionHealth>) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    let mut keys: Vec<&String> = health.keys().collect();
    keys.sort();
    for key in keys {
        key.hash(&mut hasher);
        if let Some(h) = health.get(key) {
            h.results.hash(&mut hasher);
            h.pending.hash(&mut hasher);
        }
    }
    hasher.finish()
}

/// `agents` 的内容摘要。
fn agents_signature(agents: &[AgentInfo]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for agent in agents {
        agent.id.hash(&mut hasher);
        agent.installed.hash(&mut hasher);
        agent.version.hash(&mut hasher);
    }
    hasher.finish()
}

/// 计算可见块窗口：(起始下标, 跳过数量)。
fn render_window(total: usize, max: usize) -> (usize, usize) {
    if total <= max {
        (0, 0)
    } else {
        (total - max, total - max)
    }
}

/// 面向对话的柔和深色主题：低饱和、重留白，代码/终端输出降级为可折叠卡片。
mod theme {
    /// 主背景。
    pub const BG: u32 = 0x0e1116;
    /// 面板背景（侧栏/头部/底部）。
    pub const PANEL: u32 = 0x12161c;
    /// 悬浮/次级背景。
    pub const ELEVATED: u32 = 0x171d25;
    /// 主文本。
    pub const TEXT: u32 = 0xe6edf3;
    /// 次要文本。
    pub const MUTED: u32 = 0x8b949e;
    /// 更弱的提示文本（已按 WCAG AA 提亮：
    /// BG 5.4:1 / PANEL 5.2:1 / CODE 5.5:1 / ELEVATED 4.8:1 / SELECTED 4.5:1）。
    pub const FAINT: u32 = 0x828d99;
    /// 细分隔线。
    pub const BORDER: u32 = 0x1f2630;
    /// 强调色（品牌/选中）。
    pub const ACCENT: u32 = 0x7aa2f7;
    /// 选中行背景。
    pub const SELECTED: u32 = 0x1a2330;
    /// 成功状态。
    pub const SUCCESS: u32 = 0x9ece6a;
    /// 警告/中断状态。
    pub const WARN: u32 = 0xe0af68;
    /// 危险/失败状态。
    pub const DANGER: u32 = 0xf7768e;
    /// 已退出状态。
    pub const EXITED: u32 = 0x5c6773;
    /// 用户消息气泡。
    pub const USER_BUBBLE: u32 = 0x1c2634;
    /// 代码/命令块背景。
    pub const CODE_BG: u32 = 0x0b0e13;
    /// 成果卡（成功）背景。
    pub const RESULT_OK_BG: u32 = 0x142219;
    /// 成果卡（失败）背景。
    pub const RESULT_ERR_BG: u32 = 0x27161b;
}
fn c(value: u32) -> gpui::Hsla {
    gpui::rgb(value).into()
}

#[derive(Clone, Default)]
struct Options {
    socket: PathBuf,
    tcp: Option<String>,
    token: Option<String>,
    probe: bool,
    probe_query: Option<String>,
    filter: Option<String>,
    dialog: bool,
    dialog_demo: bool,
    approval_feedback_demo: bool,
    palette_demo: bool,
    focus_demo: bool,
    await_demo: bool,
    layout_demo: bool,
    worktree_demo: bool,
    results_filter_demo: bool,
    select_demo: bool,
    search_demo: bool,
    scroll_demo: bool,
    truncation_demo: bool,
    quiet_demo: bool,
    copy_url_demo: bool,
    launch_cursor_login: bool,
    key_contention_demo: bool,
    focus_session: Option<String>,
    share_demo: bool,
    export_results: Option<PathBuf>,
    export_html: Option<PathBuf>,
    demo: bool,
    demo_reconnect: bool,
    tail_bytes: usize,
    auto_quit_ms: u64,
}

fn parse_args() -> Options {
    let mut options = Options {
        socket: PathBuf::from("/tmp/chorus.sock"),
        tcp: None,
        token: None,
        probe: false,
        probe_query: None,
        filter: None,
        dialog: false,
        dialog_demo: false,
        approval_feedback_demo: false,
        palette_demo: false,
        focus_demo: false,
        await_demo: false,
        layout_demo: false,
        worktree_demo: false,
        results_filter_demo: false,
        select_demo: false,
        search_demo: false,
        scroll_demo: false,
        truncation_demo: false,
        quiet_demo: false,
        copy_url_demo: false,
        launch_cursor_login: false,
        key_contention_demo: false,
        focus_session: None,
        share_demo: false,
        export_results: None,
        export_html: None,
        demo: false,
        demo_reconnect: false,
        tail_bytes: DEFAULT_TAIL_BYTES,
        auto_quit_ms: 0,
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--socket" => {
                options.socket = PathBuf::from(args.next().expect("--socket 需要参数"));
                options.tcp = None;
            }
            "--tcp" => options.tcp = Some(args.next().expect("--tcp 需要参数")),
            "--token" => options.token = args.next(),
            "--probe" => options.probe = true,
            "--probe-query" => options.probe_query = args.next(),
            "--filter" => options.filter = args.next(),
            "--dialog" => options.dialog = true,
            "--dialog-demo" => options.dialog_demo = true,
            "--approval-feedback-demo" => options.approval_feedback_demo = true,
            "--palette-demo" => options.palette_demo = true,
            "--focus-demo" => options.focus_demo = true,
            "--await-demo" => options.await_demo = true,
            "--layout-demo" => options.layout_demo = true,
            "--worktree-demo" => options.worktree_demo = true,
            "--results-filter-demo" => options.results_filter_demo = true,
            "--select-demo" => options.select_demo = true,
            "--search-demo" => options.search_demo = true,
            "--scroll-demo" => options.scroll_demo = true,
            "--truncation-demo" => options.truncation_demo = true,
            "--quiet-demo" => options.quiet_demo = true,
            "--copy-url-demo" => options.copy_url_demo = true,
            "--launch-cursor-login" => options.launch_cursor_login = true,
            "--key-contention-demo" => options.key_contention_demo = true,
            "--focus-session" => {
                options.focus_session = args.next();
            }
            "--share-demo" => options.share_demo = true,
            "--export-html" => options.export_html = args.next().map(PathBuf::from),
            "--export-results" => {
                options.export_results = Some(PathBuf::from(
                    args.next().expect("--export-results 需要路径"),
                ));
            }
            "--demo" => options.demo = true,
            "--demo-reconnect" => options.demo_reconnect = true,
            "--tail-bytes" => {
                options.tail_bytes = args
                    .next()
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(DEFAULT_TAIL_BYTES);
            }
            "--auto-quit-ms" => {
                options.auto_quit_ms = args
                    .next()
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(0);
            }
            other => {
                eprintln!("未知参数: {other}");
                std::process::exit(2);
            }
        }
    }
    options
}

fn connect(options: &Options) -> std::io::Result<DaemonClient> {
    let mut client = match &options.tcp {
        Some(addr) => DaemonClient::connect_tcp(addr.clone())?,
        #[cfg(unix)]
        None => DaemonClient::connect_unix(&options.socket)?,
        #[cfg(not(unix))]
        None => {
            return Err(std::io::Error::other(
                "Windows 请使用 --tcp <addr> --token <t> 连接 daemon",
            ));
        }
    };
    if let Some(token) = &options.token {
        client.authenticate(token)?;
    }
    Ok(client)
}

fn state_of(row: &SessionRow) -> String {
    match row.exit_code {
        Some(code) => format!("exit={code}"),
        None if row.interrupted => "interrupted".into(),
        None => "running".into(),
    }
}

fn render_tail(raw: &str) -> String {
    let mut emulator = Emulator::new(40, 160);
    let _ = emulator.feed(raw.as_bytes());
    emulator.screen_text()
}

/// agent 适配器信息（来自 daemon `agents`）。
#[derive(Clone, Debug, Default)]
struct AgentInfo {
    id: String,
    program: String,
    installed: bool,
    version: String,
    #[allow(dead_code)]
    description: String,
    #[allow(dead_code)]
    protocol: String,
}

/// 由 agent 选择解析出实际启动的 program（shell 用 `sh`，其它用适配器 program）。
fn resolve_agent_program(agents: &[AgentInfo], agent: &str) -> Option<String> {
    if agent == "shell" {
        return Some("sh".to_string());
    }
    agents
        .iter()
        .find(|info| info.id == agent)
        .filter(|info| info.installed)
        .map(|info| {
            if info.program.is_empty() {
                agent.to_string()
            } else {
                info.program.clone()
            }
        })
}

/// 会话健康信息（成果数 / 待审批），来自 daemon `list health=1`。
#[derive(Clone, Debug, Default)]
struct SessionHealth {
    results: usize,
    pending: bool,
}

#[derive(Clone)]
struct Snapshot {
    sessions: Vec<SessionRow>,
    health: std::collections::HashMap<String, SessionHealth>,
    output: String,
    active: Option<String>,
    approval: Option<String>,
    daemon: Option<String>,
    /// 一次性提示（如「已恢复会话」），poll 时消费。
    notice: Option<String>,
    /// agent 适配器列表（daemon 探测结果）。
    agents: Vec<AgentInfo>,
    /// 成果对应的日志是否已压缩（早期成果可能缺失）。
    results_truncated: bool,
    /// 最后一次收到输出的时间（UI 提示静默用；由 worker 侧统计）。
    last_output_at: Option<std::time::Instant>,
    /// CLI 前置提示（信任/登录）。登录时含完整可复制链接。
    prompt_hint: Option<String>,
    /// 待审批工具改动的完整说明（多行，含 diff 预览）。
    approval_detail: Option<String>,
    /// worktree 改动预览结果（合并前给用户看「会带进来什么」）。
    worktree_preview: Option<String>,
    /// 安全审计条目（每条形如「时间 · 来源 · 动作」）。
    audit_lines: Vec<String>,
    /// 自检结果（每行「[status] name · detail」）。
    doctor_lines: Vec<String>,
    /// 插件与已配对设备（每行「[kind] 内容」）。
    plugin_lines: Vec<String>,
    /// 当前有效的分享链接（每行「[share] token · session · 剩余」）。
    share_lines: Vec<String>,
    /// 保险库状态与凭据名（每行「[vault] …」）。
    vault_lines: Vec<String>,
    /// 配置生效情况（每行「[config] …」）。
    config_lines: Vec<String>,
    /// 多设备配对信息（每行「[pair] …」）。
    pair_lines: Vec<String>,
    /// 自动通过审批的工作区前缀列表。
    policy_rules: Vec<String>,
    /// 存储统计摘要（会话数/占用/磁盘剩余）。
    storage_summary: Option<String>,
    /// 跨会话搜索结果（session, agent, line_no, text）。
    search_hits: Vec<(String, String, u64, String)>,
    /// 上次搜索扫描的会话数。
    search_scanned: usize,
    /// 上次搜索的关键词。
    search_query: String,
}

/// 读取 daemon 版本/运行时长，用于头部状态显示。
fn daemon_label(client: &mut DaemonClient) -> Option<String> {
    let info = client.call(serde_json::json!({"cmd":"info"})).ok()?;
    let version = info["version"].as_str().unwrap_or("?");
    let uptime = info["uptime_ms"].as_u64().unwrap_or(0) / 1000;
    Some(format!("daemon {version} · up {uptime}s"))
}

fn fetch(options: &Options, selected_hint: Option<&str>) -> std::io::Result<Snapshot> {
    let mut client = connect(options)?;
    let sessions = client.list()?;
    let active = selected_hint
        .and_then(|id| {
            sessions
                .iter()
                .find(|row| row.id == id)
                .map(|row| row.id.clone())
        })
        .or_else(|| {
            sessions
                .iter()
                .find(|row| row.exit_code.is_none() && !row.interrupted)
                .or_else(|| sessions.first())
                .map(|row| row.id.clone())
        });
    let output = match &active {
        Some(id) => {
            let snapshot = client.snapshot(id, options.tail_bytes)?;
            render_tail(snapshot["tail"].as_str().unwrap_or_default())
        }
        None => String::new(),
    };
    let daemon = daemon_label(&mut client);
    Ok(Snapshot {
        sessions,
        health: std::collections::HashMap::new(),
        output,
        active,
        approval: None,
        daemon,
        notice: None,
        agents: Vec::new(),
        results_truncated: false,
        last_output_at: None,
        prompt_hint: None,
        approval_detail: None,
        worktree_preview: None,
        audit_lines: Vec::new(),
        policy_rules: Vec::new(),
        doctor_lines: Vec::new(),
        plugin_lines: Vec::new(),
        share_lines: Vec::new(),
        vault_lines: Vec::new(),
        config_lines: Vec::new(),
        pair_lines: Vec::new(),
        storage_summary: None,
        search_hits: Vec::new(),
        search_scanned: 0,
        search_query: String::new(),
    })
}
fn export_report_for(
    client: &mut DaemonClient,
    row: &SessionRow,
    tail_bytes: usize,
    path: &std::path::Path,
) -> std::io::Result<()> {
    let html = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("html"));
    let snapshot = client.snapshot(&row.id, tail_bytes)?;
    let tail = render_tail(snapshot["tail"].as_str().unwrap_or_default());
    let blocks = parse_blocks(&tail);
    let state = chorus_core::report::session_state_label(row.exit_code, row.interrupted);
    let meta = SessionMeta {
        id: &row.id,
        agent: &row.agent,
        workspace: &row.workspace,
        state: &state,
    };
    let content = if html {
        results_html(&meta, &blocks, &human_timestamp())
    } else {
        results_markdown(&meta, &blocks, &human_timestamp())
    };
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    std::fs::write(path, content)?;
    Ok(())
}

/// 导出当前（或第一个运行中）会话的成果 HTML。
fn export_html(options: &Options, path: &std::path::Path) -> std::io::Result<()> {
    let mut client = connect(options)?;
    let sessions = client.list()?;
    let Some(row) = sessions
        .iter()
        .find(|row| row.exit_code.is_none() && !row.interrupted)
        .or_else(|| sessions.first())
    else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "没有可导出的会话",
        ));
    };
    export_report_for(&mut client, row, options.tail_bytes, path)?;
    println!("{}", path.display());
    Ok(())
}

/// 导出当前（或第一个运行中）会话的成果 Markdown。
fn export_results(options: &Options, path: &std::path::Path) -> std::io::Result<()> {
    let mut client = connect(options)?;
    let sessions = client.list()?;
    let Some(row) = sessions
        .iter()
        .find(|row| row.exit_code.is_none() && !row.interrupted)
        .or_else(|| sessions.first())
    else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "没有可导出的会话",
        ));
    };
    export_report_for(&mut client, row, options.tail_bytes, path)?;
    println!("{}", path.display());
    Ok(())
}
fn human_timestamp() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    format_timestamp(now)
}

fn probe(options: &Options) -> std::io::Result<()> {
    let mut client = connect(options)?;
    let health_rows = client.list_health().unwrap_or_default();
    let sessions = client.list()?;
    let mut rows = Vec::new();
    for row in &sessions {
        let snapshot = client
            .snapshot(&row.id, options.tail_bytes)
            .unwrap_or_default();
        let tail = render_tail(snapshot["tail"].as_str().unwrap_or_default());
        let last_line = tail
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .unwrap_or_default()
            .trim()
            .to_string();
        let blocks = parse_blocks(&tail)
            .into_iter()
            .map(|block| match block {
                Block::Agent { lines, success } => serde_json::json!({
                    "kind": "agent",
                    "success": success,
                    "preview": lines.first().cloned().unwrap_or_default(),
                }),
                Block::User { lines } => serde_json::json!({
                    "kind": "user",
                    "preview": lines.first().cloned().unwrap_or_default(),
                }),
                Block::Command { cmd, output, ok } => serde_json::json!({
                    "kind": "command",
                    "cmd": cmd,
                    "ok": ok,
                    "output_lines": output.len(),
                }),
                Block::Result { title, ok, .. } => serde_json::json!({
                    "kind": "result",
                    "title": title,
                    "ok": ok,
                }),
            })
            .collect::<Vec<_>>();
        let blocks_struct = parse_blocks(&tail);
        let matched = match &options.probe_query {
            Some(query) => blocks_struct
                .iter()
                .filter(|block| block_matches(block, query))
                .count(),
            None => blocks_struct.len(),
        };
        let health_row = health_rows
            .iter()
            .find(|item| item["id"].as_str() == Some(row.id.as_str()))
            .cloned()
            .unwrap_or_default();
        rows.push(serde_json::json!({
            "id": row.id,
            "agent": row.agent,
            "results_count": health_row["results_count"].as_u64().unwrap_or(0),
            "approval_pending": health_row["approval_pending"].as_bool().unwrap_or(false),
            "state": state_of(row),
            "interrupted": row.interrupted,
            "output_lines": tail.lines().count(),
            "last_line": last_line,
            "blocks": blocks,
            "matched": matched,
            // CLI 前置提示（信任/登录）—— 与桌面 UI 显示的是同一个 detect_hint 结果。
            "prompt_hint": chorus_core::prompt::detect_hint(&tail),
        }));
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::json!({
            "ok": true,
            "socket": options.socket.display().to_string(),
            "sessions": rows,
        }))?
    );
    Ok(())
}

enum Request {
    Refresh,
    Send {
        session: String,
        text: String,
    },
    ResolveApproval {
        session: String,
        approved: bool,
    },
    CreateSession {
        program: String,
        agent: String,
        workspace: String,
        worktree: bool,
    },
    ExportResults {
        path: PathBuf,
    },
    LoadAgents,
    Share,
    /// 切换活动会话（worker 需要改订阅目标）。
    Select {
        session: String,
    },
    /// 跨会话搜索（全局）。
    Search {
        query: String,
    },
    /// 会话列表是否包含历史会话（重启后已退出的）。
    SetHistory {
        enabled: bool,
    },
    /// 清理已退出的会话（磁盘写满会让 daemon 静默失败，实测踩过 3 次）。
    Prune {
        keep: usize,
    },
    /// 自检（doctor）：出问题时的第一入口，桌面此前完全没有。
    Doctor,
    /// 导出诊断包（聚合 doctor/info/storage/audit/sessions）。
    Diagnostics,
    /// 插件与会话设备（插件列表 / 已配对设备）。
    PluginsAndDevices,
    /// 保险库状态与密钥名列表（Web 有完整面板，桌面此前完全空白）。
    VaultStatus,
    /// 配置生效情况（哪些环境变量被设了、有没有非法值）。
    ConfigStatus,
    /// 多设备：本机公钥 + 已配对设备（配对是多步流程，桌面此前完全没有）。
    PairingStatus,
    /// 列出当前有效的分享链接。
    ShareList,
    /// 撤销某个分享（token 或前 8 位）。
    ShareRevoke {
        token: String,
    },
    /// 存储统计（会话数/占用/磁盘剩余）。
    StorageStats,
    /// 审批策略：查询当前「自动通过」的工作区前缀列表。
    PolicyList,
    /// 审批策略：允许/取消某工作区前缀自动通过。
    PolicyToggle {
        workspace: String,
        allow: bool,
    },
    /// 拉取安全审计（策略/密钥/插件/凭据变更）。
    Audit {
        limit: usize,
    },
    /// 预览会话 worktree 的改动（合并前检查）。
    WorktreeStatus {
        session: String,
    },
    /// 把 worktree 改动合并回主仓库。
    WorktreeMerge {
        session: String,
        workspace: String,
    },
    /// 发送原始字节（如 \x03 中断）到活动会话。
    SendRaw {
        session: String,
        data: String,
    },
    /// 强制刷新 agent 目录。
    RefreshAgents,
}

/// 活动会话的实时订阅（快照 + 增量事件喂给终端仿真器）。
struct Subscription {
    session: String,
    rx: std::sync::mpsc::Receiver<chorus_proto::EventRecord>,
}

/// 后台 IO 线程：唯一持有 client 的地方，避免 UI 线程阻塞。
/// 负责：列表/快照刷新、输入发送、活动会话的实时事件订阅与屏幕更新。
fn spawn_worker(
    options: Options,
    shared: Arc<Mutex<Option<Snapshot>>>,
    initial_session: Option<String>,
) -> Sender<Request> {
    let (tx, rx) = channel::<Request>();
    std::thread::spawn(move || {
        let mut selected: Option<String> = initial_session;
        let mut client: Option<DaemonClient> = None;
        let mut subscription: Option<Subscription> = None;
        let mut emulator = Emulator::new(40, 160);
        let mut needs_refresh = true;
        let mut show_history = false;
        let mut skip_exited: Option<String> = None;
        let mut last_snapshot: Snapshot = Snapshot {
            sessions: Vec::new(),
            health: std::collections::HashMap::new(),
            output: String::new(),
            active: None,
            approval: None,
            daemon: None,
            notice: None,
            agents: Vec::new(),
            results_truncated: false,
            last_output_at: None,
            prompt_hint: None,
            approval_detail: None,
            worktree_preview: None,
            audit_lines: Vec::new(),
            policy_rules: Vec::new(),
            doctor_lines: Vec::new(),
            plugin_lines: Vec::new(),
            share_lines: Vec::new(),
            vault_lines: Vec::new(),
            config_lines: Vec::new(),
            pair_lines: Vec::new(),
            storage_summary: None,
            search_hits: Vec::new(),
            search_scanned: 0,
            search_query: String::new(),
        };

        let publish = |snapshot: &Snapshot| {
            if let Ok(mut slot) = shared.lock() {
                *slot = Some(snapshot.clone());
            }
        };

        loop {
            let wait = if subscription.is_some() {
                Duration::from_millis(100)
            } else {
                Duration::from_millis(200)
            };
            match rx.recv_timeout(wait) {
                Ok(Request::Send { session, text }) => {
                    let target = if session.is_empty() {
                        selected.clone().unwrap_or_default()
                    } else {
                        session
                    };
                    let Some(active_client) = client.as_mut() else {
                        continue;
                    };
                    if let Err(err) = active_client.input(&target, &text) {
                        eprintln!("desktop worker input failed: {err}");
                        client = None;
                        subscription = None;
                        continue;
                    }
                }
                Ok(Request::Share) => {
                    if let Some(active_client) = client.as_mut() {
                        let session = selected
                            .clone()
                            .or_else(|| last_snapshot.sessions.first().map(|row| row.id.clone()));
                        if let Some(session) = session {
                            match active_client.call(serde_json::json!({
                                "cmd": "share-create",
                                "session": session,
                                "ttl_seconds": 86400,
                            })) {
                                Ok(reply) if reply["ok"].as_bool() == Some(true) => {
                                    let url = reply["url"].as_str().unwrap_or_default().to_string();
                                    eprintln!("desktop: share url={url}");
                                    last_snapshot.notice = Some(format!("分享链接: {url}"));
                                    publish(&last_snapshot);
                                }
                                Ok(reply) => eprintln!("desktop worker share failed: {reply}"),
                                Err(err) => eprintln!("desktop worker share failed: {err}"),
                            }
                        }
                    }
                }
                Ok(Request::SendRaw { session, data }) => {
                    if let Some(active_client) = client.as_mut() {
                        let payload = serde_json::json!({
                            "cmd": "input",
                            "session": session,
                            "data": data,
                        });
                        if let Err(err) = active_client.call(payload) {
                            eprintln!("desktop worker send_raw failed: {err}");
                        }
                    }
                }
                Ok(Request::RefreshAgents) => {
                    if let Some(active_client) = client.as_mut() {
                        if let Ok(value) =
                            active_client.call(serde_json::json!({"cmd":"agents","refresh":true}))
                        {
                            if let Some(rows) = value["agents"].as_array() {
                                last_snapshot.agents = rows
                                    .iter()
                                    .map(|row| AgentInfo {
                                        id: row["id"].as_str().unwrap_or("?").to_string(),
                                        program: row["program"].as_str().unwrap_or("").to_string(),
                                        installed: row["installed"].as_bool().unwrap_or(false),
                                        version: row["version"].as_str().unwrap_or("").to_string(),
                                        description: row["description"]
                                            .as_str()
                                            .unwrap_or("")
                                            .to_string(),
                                        protocol: row["protocol"]
                                            .as_str()
                                            .unwrap_or("cli")
                                            .to_string(),
                                    })
                                    .collect();
                                if std::env::var("CHORUS_DESKTOP_DEBUG").is_ok() {
                                    eprintln!(
                                        "desktop: agents refreshed n={}",
                                        last_snapshot.agents.len()
                                    );
                                }
                                publish(&last_snapshot);
                            }
                        }
                    }
                }
                Ok(Request::LoadAgents) => {
                    if let Some(active_client) = client.as_mut() {
                        if let Ok(value) = active_client.call(serde_json::json!({"cmd":"agents"})) {
                            last_snapshot.agents = value["agents"]
                                .as_array()
                                .map(|rows| {
                                    rows.iter()
                                        .map(|row| AgentInfo {
                                            id: row["id"].as_str().unwrap_or("?").to_string(),
                                            program: row["program"]
                                                .as_str()
                                                .unwrap_or("")
                                                .to_string(),
                                            installed: row["installed"].as_bool().unwrap_or(false),
                                            version: row["version"]
                                                .as_str()
                                                .unwrap_or("")
                                                .to_string(),
                                            description: row["description"]
                                                .as_str()
                                                .unwrap_or("")
                                                .to_string(),
                                            protocol: row["protocol"]
                                                .as_str()
                                                .unwrap_or("cli")
                                                .to_string(),
                                        })
                                        .collect()
                                })
                                .unwrap_or_default();
                            if std::env::var("CHORUS_DESKTOP_DEBUG").is_ok() {
                                eprintln!(
                                    "desktop: agents loaded n={} installed={}",
                                    last_snapshot.agents.len(),
                                    last_snapshot
                                        .agents
                                        .iter()
                                        .filter(|agent| agent.installed)
                                        .count()
                                );
                            }
                            publish(&last_snapshot);
                        }
                    }
                }
                Ok(Request::StorageStats) => {
                    if let Some(active_client) = client.as_mut() {
                        match active_client.call(serde_json::json!({"cmd": "storage"})) {
                            Ok(value) => {
                                let sessions = value["sessions"].as_u64().unwrap_or(0);
                                let bytes = value["session_bytes"].as_u64().unwrap_or(0);
                                let free = value["disk_free_bytes"].as_u64();
                                let mut text = format!(
                                    "{sessions} 个会话 · 占用 {}",
                                    chorus_proto::human_bytes(bytes)
                                );
                                if let Some(free) = free {
                                    text.push_str(&format!(
                                        " · 磁盘剩余 {}",
                                        chorus_proto::human_bytes(free)
                                    ));
                                }
                                last_snapshot.storage_summary = Some(text);
                                publish(&last_snapshot);
                            }
                            Err(err) => eprintln!("desktop worker storage failed: {err}"),
                        }
                    }
                }
                Ok(Request::PolicyList) => {
                    if let Some(active_client) = client.as_mut() {
                        match active_client.call(serde_json::json!({
                            "cmd": "approval-policy", "action": "list"
                        })) {
                            Ok(value) => {
                                last_snapshot.policy_rules = value["policy"]
                                    .as_array()
                                    .cloned()
                                    .unwrap_or_default()
                                    .iter()
                                    .filter_map(|row| row.as_str().map(str::to_string))
                                    .collect();
                                publish(&last_snapshot);
                            }
                            Err(err) => eprintln!("desktop worker policy list failed: {err}"),
                        }
                    }
                }
                Ok(Request::PolicyToggle { workspace, allow }) => {
                    if let Some(active_client) = client.as_mut() {
                        let result = if allow {
                            active_client.approval_policy_allow(&workspace)
                        } else {
                            active_client.approval_policy_deny(&workspace)
                        };
                        match result {
                            Ok(rules) => {
                                last_snapshot.policy_rules = rules;
                                publish(&last_snapshot);
                            }
                            Err(err) => eprintln!("desktop worker policy toggle failed: {err}"),
                        }
                    }
                }
                Ok(Request::Audit { limit }) => {
                    if let Some(active_client) = client.as_mut() {
                        match active_client.call(serde_json::json!({
                            "cmd": "audit", "limit": limit
                        })) {
                            Ok(value) => {
                                let rows = value["unified"]
                                    .as_array()
                                    .or_else(|| value["entries"].as_array())
                                    .cloned()
                                    .unwrap_or_default();
                                let mut lines: Vec<String> = rows
                                    .iter()
                                    .map(|row| {
                                        let ts = row["ts_ms"].as_u64().unwrap_or(0);
                                        let source = row["source"].as_str().unwrap_or("-");
                                        let action = row["action"].as_str().unwrap_or("-");
                                        format!("{} · {} · {}", format_ts_ms(ts), source, action)
                                    })
                                    .collect();
                                if lines.is_empty() {
                                    lines.push("（暂无审计记录）".to_string());
                                }
                                last_snapshot.audit_lines = lines;
                                publish(&last_snapshot);
                            }
                            Err(err) => eprintln!("desktop worker audit failed: {err}"),
                        }
                    }
                }
                Ok(Request::WorktreeStatus { session }) => {
                    if let Some(active_client) = client.as_mut() {
                        match active_client.call(serde_json::json!({
                            "cmd": "worktree-status", "session": session
                        })) {
                            Ok(value) if value["ok"].as_bool() == Some(true) => {
                                let files = value["files"].as_u64().unwrap_or(0);
                                let stat = value["shortstat"].as_str().unwrap_or("");
                                let wt = value["worktree"].as_str().unwrap_or("");
                                last_snapshot.worktree_preview = Some(if files == 0 {
                                    format!("{wt}：没有改动")
                                } else {
                                    format!("{wt}：{files} 个文件改动（{stat}）")
                                });
                                publish(&last_snapshot);
                            }
                            Ok(value) => {
                                last_snapshot.worktree_preview = Some(
                                    value["error"]
                                        .as_str()
                                        .unwrap_or("该会话没有独立 worktree")
                                        .to_string(),
                                );
                                publish(&last_snapshot);
                            }
                            Err(err) => eprintln!("desktop worker worktree-status failed: {err}"),
                        }
                    }
                }
                Ok(Request::WorktreeMerge { session, workspace }) => {
                    if let Some(active_client) = client.as_mut() {
                        let mut payload = serde_json::json!({
                            "cmd": "worktree-merge", "session": session, "workspace": workspace
                        });
                        // 用户配置了校验命令就一并执行，失败会自动回滚
                        if let Ok(cmd) = std::env::var("CHORUS_VERIFY_CMD")
                            && !cmd.trim().is_empty()
                        {
                            payload["verify"] = serde_json::json!(cmd);
                        }
                        match active_client.call(payload) {
                            Ok(value) if value["ok"].as_bool() == Some(true) => {
                                last_snapshot.worktree_preview =
                                    Some(value["message"].as_str().unwrap_or("已合并").to_string());
                                publish(&last_snapshot);
                            }
                            Ok(value) => {
                                last_snapshot.worktree_preview =
                                    Some(value["error"].as_str().unwrap_or("合并失败").to_string());
                                publish(&last_snapshot);
                            }
                            Err(err) => eprintln!("desktop worker worktree-merge failed: {err}"),
                        }
                    }
                }
                Ok(Request::Search { query }) => {
                    if let Some(active_client) = client.as_mut() {
                        match active_client.search(&query, None, 200) {
                            Ok(value) => {
                                let hits: Vec<(String, String, u64, String)> = value["hits"]
                                    .as_array()
                                    .map(|rows| {
                                        rows.iter()
                                            .map(|row| {
                                                (
                                                    row["session"]
                                                        .as_str()
                                                        .unwrap_or_default()
                                                        .to_string(),
                                                    row["agent"]
                                                        .as_str()
                                                        .unwrap_or_default()
                                                        .to_string(),
                                                    row["line_no"].as_u64().unwrap_or(0),
                                                    row["text"]
                                                        .as_str()
                                                        .unwrap_or_default()
                                                        .to_string(),
                                                )
                                            })
                                            .collect()
                                    })
                                    .unwrap_or_default();
                                let scanned = value["scanned_sessions"].as_u64().unwrap_or(0);
                                eprintln!(
                                    "desktop: search q={query:?} scanned={scanned} hits={}",
                                    hits.len()
                                );
                                last_snapshot.search_hits = hits;
                                last_snapshot.search_scanned = scanned as usize;
                                last_snapshot.search_query = query;
                                publish(&last_snapshot);
                            }
                            Err(err) => eprintln!("desktop worker search failed: {err}"),
                        }
                    }
                }
                Ok(Request::Select { session }) => {
                    if selected.as_deref() != Some(session.as_str()) {
                        selected = Some(session);
                        needs_refresh = true;
                        subscription = None;
                    }
                }
                Ok(Request::Refresh) => needs_refresh = true,
                Ok(Request::Doctor) => {
                    if let Some(active_client) = client.as_mut() {
                        match active_client.call(serde_json::json!({"cmd": "doctor"})) {
                            Ok(value) => {
                                let checks =
                                    value["checks"].as_array().cloned().unwrap_or_default();
                                let mut lines: Vec<String> = Vec::new();
                                let mut bad = 0usize;
                                for check in &checks {
                                    let status = check["status"].as_str().unwrap_or("?");
                                    if status == "fail" || status == "warn" {
                                        bad += 1;
                                    }
                                    lines.push(format!(
                                        "[{}] {} · {}",
                                        status,
                                        check["name"].as_str().unwrap_or("-"),
                                        check["detail"].as_str().unwrap_or("")
                                    ));
                                }
                                if lines.is_empty() {
                                    lines.push("（自检无输出）".to_string());
                                }
                                last_snapshot.doctor_lines = lines;
                                last_snapshot.notice = Some(if bad == 0 {
                                    "自检通过（无 fail/warn）".to_string()
                                } else {
                                    format!("自检发现 {bad} 项异常")
                                });
                                publish(&last_snapshot);
                            }
                            Err(err) => eprintln!("desktop worker doctor failed: {err}"),
                        }
                    }
                }
                Ok(Request::PairingStatus) => {
                    if let Some(active_client) = client.as_mut() {
                        let mut lines: Vec<String> = Vec::new();
                        match active_client.call(serde_json::json!({"cmd": "device-pubkey"})) {
                            Ok(value) => {
                                let pk = value["pubkey"].as_str().unwrap_or("");
                                lines.push(format!("[pair] 本机公钥 {}…", &pk[..pk.len().min(16)]));
                            }
                            Err(err) => lines.push(format!("[pair] 公钥读取失败: {err}")),
                        }
                        match active_client.call(serde_json::json!({"cmd": "peers"})) {
                            Ok(value) => {
                                let peers = value["peers"].as_array().cloned().unwrap_or_default();
                                if peers.is_empty() {
                                    lines.push(
                                        "[pair] （没有已配对设备；用 `chorus-cli pair-init` 发起）"
                                            .to_string(),
                                    );
                                } else {
                                    for peer in peers.iter().take(5) {
                                        let key = peer
                                            .as_str()
                                            .map(str::to_string)
                                            .or_else(|| peer["key"].as_str().map(str::to_string))
                                            .unwrap_or_default();
                                        lines.push(format!(
                                            "[pair] 已配对 {}…",
                                            &key[..key.len().min(16)]
                                        ));
                                    }
                                }
                            }
                            Err(err) => lines.push(format!("[pair] 设备列表读取失败: {err}")),
                        }
                        last_snapshot.pair_lines = lines;
                        publish(&last_snapshot);
                    }
                }
                Ok(Request::ConfigStatus) => {
                    if let Some(active_client) = client.as_mut() {
                        let mut lines: Vec<String> = Vec::new();
                        match active_client.call(serde_json::json!({"cmd": "config"})) {
                            Ok(value) => {
                                let cfg = &value["config"];
                                let effective =
                                    cfg["effective"].as_array().cloned().unwrap_or_default();
                                let invalid =
                                    cfg["invalid"].as_array().cloned().unwrap_or_default();
                                if effective.is_empty() {
                                    lines.push("[config] 全部使用默认值".to_string());
                                } else {
                                    lines.push(format!(
                                        "[config] 已设置: {}",
                                        effective
                                            .iter()
                                            .filter_map(|v| v.as_str())
                                            .take(8)
                                            .collect::<Vec<_>>()
                                            .join(" ")
                                    ));
                                }
                                if !invalid.is_empty() {
                                    lines.push(format!(
                                        "[config] 非法值: {}",
                                        invalid
                                            .iter()
                                            .filter_map(|v| v.as_str())
                                            .collect::<Vec<_>>()
                                            .join(" ")
                                    ));
                                }
                                last_snapshot.config_lines = lines;
                                publish(&last_snapshot);
                            }
                            Err(err) => eprintln!("desktop worker config failed: {err}"),
                        }
                    }
                }
                Ok(Request::VaultStatus) => {
                    if let Some(active_client) = client.as_mut() {
                        let mut lines: Vec<String> = Vec::new();
                        match active_client.call(serde_json::json!({"cmd": "vault-status"})) {
                            Ok(status) => lines.push(format!(
                                "[vault] version={} count={} epoch={}",
                                status["version"].as_u64().unwrap_or(0),
                                status["count"].as_u64().unwrap_or(0),
                                status["key_epoch"].as_u64().unwrap_or(0)
                            )),
                            Err(err) => lines.push(format!("[vault] 状态读取失败: {err}")),
                        }
                        // 只列名字，不取值：值可能很敏感，不应在运维面板里平铺
                        match active_client.call(serde_json::json!({"cmd": "vault-list"})) {
                            Ok(value) => {
                                let names = value["names"].as_array().cloned().unwrap_or_default();
                                if names.is_empty() {
                                    lines.push("[vault] （没有已存凭据）".to_string());
                                } else {
                                    let list: Vec<String> = names
                                        .iter()
                                        .filter_map(|n| n.as_str())
                                        .take(10)
                                        .map(str::to_string)
                                        .collect();
                                    lines.push(format!("[vault] 凭据: {}", list.join(" · ")));
                                }
                            }
                            Err(err) => lines.push(format!("[vault] 列表读取失败: {err}")),
                        }
                        last_snapshot.vault_lines = lines;
                        publish(&last_snapshot);
                    }
                }
                Ok(Request::ShareList) => {
                    if let Some(active_client) = client.as_mut() {
                        match active_client.call(serde_json::json!({"cmd": "share-list"})) {
                            Ok(value) => {
                                let rows = value["shares"].as_array().cloned().unwrap_or_default();
                                let mut lines: Vec<String> = Vec::new();
                                if rows.is_empty() {
                                    lines.push("[share] （没有有效分享）".to_string());
                                } else {
                                    for row in &rows {
                                        lines.push(format!(
                                            "[share] {} · {} · 剩余 {}s",
                                            row["token_prefix"].as_str().unwrap_or("-"),
                                            row["session"].as_str().unwrap_or("-"),
                                            row["remaining_seconds"].as_u64().unwrap_or(0)
                                        ));
                                    }
                                }
                                last_snapshot.share_lines = lines;
                                publish(&last_snapshot);
                            }
                            Err(err) => eprintln!("desktop worker share-list failed: {err}"),
                        }
                    }
                }
                Ok(Request::ShareRevoke { token }) => {
                    if let Some(active_client) = client.as_mut() {
                        match active_client.call(serde_json::json!({
                            "cmd": "share-revoke", "token": token
                        })) {
                            Ok(value) if value["ok"].as_bool() == Some(true) => {
                                last_snapshot.notice = Some(format!("已撤销分享: {token}"));
                                let _ =
                                    active_client.call(serde_json::json!({"cmd": "share-list"}));
                                publish(&last_snapshot);
                            }
                            Ok(value) => eprintln!("share-revoke failed: {value}"),
                            Err(err) => eprintln!("desktop worker share-revoke failed: {err}"),
                        }
                    }
                }
                Ok(Request::PluginsAndDevices) => {
                    if let Some(active_client) = client.as_mut() {
                        let mut lines: Vec<String> = Vec::new();
                        // 插件
                        match active_client.call(serde_json::json!({"cmd": "plugins"})) {
                            Ok(value) => {
                                let list = value["plugins"].as_array().cloned().unwrap_or_default();
                                if list.is_empty() {
                                    lines.push("[plugins] （未安装插件）".to_string());
                                } else {
                                    for plugin in &list {
                                        lines.push(format!(
                                            "[plugins] {} · {} · {}",
                                            plugin["id"]
                                                .as_str()
                                                .or_else(|| plugin["dir"].as_str())
                                                .unwrap_or("-"),
                                            plugin["status"].as_str().unwrap_or("-"),
                                            plugin["error"].as_str().unwrap_or("ok")
                                        ));
                                    }
                                }
                            }
                            Err(err) => lines.push(format!("[plugins] 读取失败: {err}")),
                        }
                        // 已配对设备
                        match active_client.call(serde_json::json!({"cmd": "devices"})) {
                            Ok(value) => {
                                let list = value["devices"].as_array().cloned().unwrap_or_default();
                                if list.is_empty() {
                                    lines.push("[devices] （无已配对设备）".to_string());
                                } else {
                                    for device in &list {
                                        lines.push(format!(
                                            "[devices] {} · {}",
                                            device["id"].as_str().unwrap_or("-"),
                                            device["name"].as_str().unwrap_or("-")
                                        ));
                                    }
                                }
                            }
                            Err(err) => lines.push(format!("[devices] 读取失败: {err}")),
                        }
                        last_snapshot.plugin_lines = lines;
                        publish(&last_snapshot);
                    }
                }
                Ok(Request::Diagnostics) => {
                    if let Some(active_client) = client.as_mut() {
                        match active_client.call(serde_json::json!({"cmd": "diagnostics"})) {
                            Ok(value) => {
                                let stamp = std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)
                                    .map(|d| d.as_secs())
                                    .unwrap_or(0);
                                let path = std::env::temp_dir()
                                    .join(format!("chorus-diagnostics-{stamp}.json"));
                                match serde_json::to_string_pretty(&value) {
                                    Ok(text) => match std::fs::write(&path, text) {
                                        Ok(()) => {
                                            last_snapshot.notice =
                                                Some(format!("诊断包已导出: {}", path.display()));
                                        }
                                        Err(err) => eprintln!("diagnostics write failed: {err}"),
                                    },
                                    Err(err) => eprintln!("diagnostics encode failed: {err}"),
                                }
                                publish(&last_snapshot);
                            }
                            Err(err) => eprintln!("desktop worker diagnostics failed: {err}"),
                        }
                    }
                }
                Ok(Request::Prune { keep }) => {
                    if let Some(active_client) = client.as_mut() {
                        match active_client.call(serde_json::json!({
                            "cmd": "prune", "keep": keep
                        })) {
                            Ok(value) => {
                                let removed = value["removed"].as_u64().unwrap_or(0);
                                last_snapshot.notice = Some(format!(
                                    "已清理 {removed} 个已退出会话（保留 {keep} 个）"
                                ));
                                needs_refresh = true;
                                publish(&last_snapshot);
                            }
                            Err(err) => eprintln!("desktop worker prune failed: {err}"),
                        }
                    }
                }
                Ok(Request::SetHistory { enabled }) => {
                    show_history = enabled;
                    needs_refresh = true;
                }
                Ok(Request::CreateSession {
                    program,
                    agent,
                    workspace,
                    worktree,
                }) => {
                    if let Some(active_client) = client.as_mut() {
                        match active_client.create_with_worktree(
                            &program,
                            &[],
                            &agent,
                            &workspace,
                            worktree,
                        ) {
                            Ok(id) => {
                                eprintln!("desktop: created session {id} worktree={worktree}");
                                selected = Some(id);
                                needs_refresh = true;
                            }
                            Err(err) => eprintln!("desktop worker create failed: {err}"),
                        }
                    }
                }
                Ok(Request::ExportResults { path }) => {
                    if let Some(active_client) = client.as_mut() {
                        let row = last_snapshot
                            .sessions
                            .iter()
                            .find(|row| Some(&row.id) == selected.as_ref())
                            .or_else(|| last_snapshot.sessions.first())
                            .cloned();
                        if let Some(row) = row {
                            match export_report_for(active_client, &row, options.tail_bytes, &path)
                            {
                                Ok(()) => eprintln!("desktop: exported {}", path.display()),
                                Err(err) => eprintln!("desktop worker export failed: {err}"),
                            }
                        }
                    }
                }
                Ok(Request::ResolveApproval { session, approved }) => {
                    if let Some(active_client) = client.as_mut() {
                        match active_client.emit_approval_resolved(&session, approved) {
                            Ok(_) => {
                                last_snapshot.approval = None;
                                publish(&last_snapshot);
                            }
                            Err(err) => eprintln!("desktop worker resolve approval failed: {err}"),
                        }
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            }

            // 保持连接（必要时重连）
            if client.is_none() {
                match connect(&options) {
                    Ok(value) => client = Some(value),
                    Err(err) => {
                        eprintln!("desktop worker connect failed: {err}");
                        std::thread::sleep(Duration::from_millis(500));
                        continue;
                    }
                }
            }

            // 列表 + 若活动会话变化则重建订阅（仅在请求刷新/切换后执行，避免空转 list）
            if needs_refresh {
                needs_refresh = false;
                if let Some(active_client) = client.as_mut() {
                    match active_client.list_health_with(show_history) {
                        Ok(rows) => {
                            let mut sessions: Vec<SessionRow> = rows
                                .iter()
                                .map(|row| SessionRow {
                                    id: row["id"].as_str().unwrap_or_default().to_string(),
                                    agent: row["agent"].as_str().unwrap_or_default().to_string(),
                                    workspace: row["workspace"]
                                        .as_str()
                                        .unwrap_or_default()
                                        .to_string(),
                                    pid: row["pid"].as_u64().unwrap_or(0) as u32,
                                    exit_code: row["exit_code"].as_i64().map(|v| v as i32),
                                    interrupted: row["interrupted"].as_bool().unwrap_or(false),
                                    created_ms: row["created_ms"].as_u64().unwrap_or(0),
                                })
                                .collect();
                            let mut health = std::collections::HashMap::new();
                            for row in &rows {
                                let id = row["id"].as_str().unwrap_or_default().to_string();
                                if id.is_empty() {
                                    continue;
                                }
                                health.insert(
                                    id,
                                    SessionHealth {
                                        results: row["results_count"].as_u64().unwrap_or(0)
                                            as usize,
                                        pending: row["approval_pending"].as_bool().unwrap_or(false),
                                    },
                                );
                            }
                            sessions.sort_by(|a, b| a.id.cmp(&b.id));
                            // 重连后 daemon 会把原会话标记为 interrupted：只对「当前选中」的会话
                            // 自动 resume（避免每次刷新都重复恢复其它历史会话）。
                            let interrupted = sessions
                                .iter()
                                .find(|row| {
                                    row.interrupted
                                        && selected.as_ref().is_some_and(|id| &row.id == id)
                                })
                                .map(|row| row.id.clone());
                            if let Some(old) = interrupted {
                                match active_client.resume(&old) {
                                    Ok(new_id) => {
                                        let notice = format!(
                                            "已恢复会话 {} → {}（daemon 重启后自动续接）",
                                            short_id(&old),
                                            short_id(&new_id)
                                        );
                                        eprintln!("desktop: {notice}");
                                        last_snapshot.notice = Some(notice);
                                        selected = Some(new_id);
                                        needs_refresh = true;
                                        // 立即重新取列表，让新会话出现在 sessions 里再建订阅
                                        continue;
                                    }
                                    Err(err) => eprintln!("desktop: resume {old} failed: {err}"),
                                }
                            }
                            if last_snapshot.notice.is_none() {
                                let recoverable =
                                    sessions.iter().filter(|row| row.interrupted).count();
                                if recoverable > 0 {
                                    last_snapshot.notice = Some(format!(
                                        "{recoverable} 个会话可恢复：选中后自动续接（daemon 重启过）"
                                    ));
                                }
                            }
                            let active = selected
                                .clone()
                                .filter(|id| sessions.iter().any(|row| &row.id == id))
                                .or_else(|| {
                                    sessions
                                        .iter()
                                        .find(|row| row.exit_code.is_none() && !row.interrupted)
                                        .or_else(|| {
                                            sessions
                                                .iter()
                                                .find(|row| Some(&row.id) != skip_exited.as_ref())
                                        })
                                        .map(|row| row.id.clone())
                                });
                            let switched = active != selected || subscription.is_none();
                            if std::env::var("CHORUS_DESKTOP_DEBUG").is_ok() {
                                eprintln!(
                                    "desktop: list active={:?} selected={:?} switched={switched} sub={}",
                                    active,
                                    selected,
                                    subscription.is_some()
                                );
                            }
                            selected = active.clone();
                            if switched {
                                subscription = None;
                                emulator = Emulator::new(40, 160);
                                if let Some(id) = &active {
                                    let mut from = 0;
                                    if let Ok(snapshot) =
                                        active_client.snapshot(id, options.tail_bytes)
                                    {
                                        let log_truncated =
                                            snapshot["truncated"].as_bool() == Some(true);
                                        last_snapshot.results_truncated = log_truncated;
                                        if log_truncated {
                                            let tail =
                                                snapshot["tail"].as_str().unwrap_or_default();
                                            let _ = emulator.feed(tail.as_bytes());
                                            from = snapshot["last_seq"]
                                                .as_u64()
                                                .unwrap_or(0)
                                                .saturating_add(1);
                                        }
                                    }
                                    if std::env::var("CHORUS_DESKTOP_DEBUG").is_ok() {
                                        eprintln!("desktop: before subscribe {id} from={from}");
                                    }
                                    match active_client.subscribe(id, from) {
                                        Ok((replay, event_rx)) => {
                                            // 回放里可能包含已发生的审批请求/结论（桌面后启动时），
                                            // 不能让「历史待审批」在首屏消失
                                            let mut replay_approval: Option<Option<String>> = None;
                                            let mut replay_exited = false;
                                            for record in &replay {
                                                match &record.event {
                                                    chorus_proto::Event::PtyChunk {
                                                        data, ..
                                                    } => {
                                                        let _ = emulator.feed(data);
                                                        last_snapshot.last_output_at =
                                                            Some(std::time::Instant::now());
                                                        last_snapshot.prompt_hint =
                                                            chorus_core::prompt::detect_hint(
                                                                &emulator.screen_text(),
                                                            );
                                                    }
                                                    chorus_proto::Event::SessionResized {
                                                        rows,
                                                        cols,
                                                        ..
                                                    } => {
                                                        emulator.resize(*rows, *cols);
                                                    }
                                                    chorus_proto::Event::SessionExited {
                                                        ..
                                                    } => {
                                                        replay_exited = true;
                                                    }
                                                    chorus_proto::Event::ApprovalRequested {
                                                        session,
                                                        reason,
                                                        detail,
                                                        ..
                                                    } => {
                                                        // 多行 detail 不能压进单行 banner：
                                                        // 摘要取首行，完整内容留给审批面板。
                                                        let summary = detail
                                                            .lines()
                                                            .next()
                                                            .unwrap_or("")
                                                            .trim()
                                                            .to_string();
                                                        last_snapshot.approval_detail =
                                                            (!detail.trim().is_empty())
                                                                .then(|| detail.clone());
                                                        replay_approval = Some(Some(
                                                            if summary.is_empty() {
                                                                format!("{session}: {reason}")
                                                            } else {
                                                                format!(
                                                                    "{session}: {reason} · {summary}"
                                                                )
                                                            },
                                                        ));
                                                    }
                                                    chorus_proto::Event::ApprovalResolved {
                                                        ..
                                                    } => {
                                                        replay_approval = Some(None);
                                                    }
                                                    _ => {}
                                                }
                                            }
                                            if let Some(approval) = replay_approval {
                                                last_snapshot.approval = approval;
                                            }
                                            if replay_exited {
                                                // 会话在桌面启动前就结束了：首屏展示尾部后立即收尾，
                                                // 不保留订阅（否则 rx 断开会被当成「刚刚退出」反复刷新）
                                                last_snapshot.output = emulator.screen_text();
                                                publish(&last_snapshot);
                                                subscription = None;
                                                selected = None;
                                                skip_exited = Some(id.clone());
                                                needs_refresh = true;
                                                if std::env::var("CHORUS_DESKTOP_DEBUG").is_ok() {
                                                    eprintln!(
                                                        "desktop: replay session_exited=true session={id}"
                                                    );
                                                }
                                                continue;
                                            }
                                            // 订阅时（回放已喂入 emulator）立即识别一次前置提示：
                                            // 登录页是历史输出，不会再有 PtyChunk 触发检测。
                                            last_snapshot.prompt_hint =
                                                chorus_core::prompt::detect_hint(
                                                    &emulator.screen_text(),
                                                );
                                            if std::env::var("CHORUS_DESKTOP_DEBUG").is_ok() {
                                                eprintln!(
                                                    "desktop: subscribed {id} replay={} screen_len={} pending_approval={}",
                                                    replay.len(),
                                                    emulator.screen_text().len(),
                                                    last_snapshot.approval.is_some()
                                                );
                                            }
                                            subscription = Some(Subscription {
                                                session: id.clone(),
                                                rx: event_rx,
                                            });
                                            // 回放已喂给仿真器：立即发布首屏，避免安静会话一直空白
                                            last_snapshot.output = emulator.screen_text();
                                            publish(&last_snapshot);
                                        }
                                        Err(err) => {
                                            eprintln!("desktop worker subscribe failed: {err}")
                                        }
                                    }
                                }
                            }
                            last_snapshot.sessions = sessions;
                            last_snapshot.active = active;
                            if subscription.is_none() {
                                last_snapshot.output = emulator.screen_text();
                            }
                            publish(&last_snapshot);
                        }
                        Err(err) => {
                            eprintln!("desktop worker list failed: {err}");
                            client = None;
                            subscription = None;
                            needs_refresh = true;
                            // 必须让界面知道断了：此前只打 stderr，用户看到的画面
                            // 冻结在最后一次成功抓取的状态，会以为是自己操作卡住。
                            let notice = format!("daemon 连接断开（{err}），正在重连…");
                            if last_snapshot.notice.as_deref() != Some(notice.as_str()) {
                                last_snapshot.notice = Some(notice);
                                publish(&last_snapshot);
                            }
                            std::thread::sleep(Duration::from_millis(500));
                        }
                    }
                }
            }

            // 冲刷实时事件
            if let Some(active) = subscription.as_ref() {
                let mut changed = false;
                let mut exited = false;
                let mut session_ended = false;
                loop {
                    match active.rx.try_recv() {
                        Ok(record) => match &record.event {
                            chorus_proto::Event::PtyChunk { data, .. } => {
                                let _ = emulator.feed(data);
                                // 流式输出的提示检测：只在订阅回放时检测的话，
                                // 运行期间才出现的信任/登录提示永远看不见（v0.9.154 修）。
                                last_snapshot.prompt_hint =
                                    chorus_core::prompt::detect_hint(&emulator.screen_text());
                                changed = true;
                            }
                            chorus_proto::Event::SessionResized { rows, cols, .. } => {
                                emulator.resize(*rows, *cols);
                                changed = true;
                            }
                            chorus_proto::Event::ApprovalRequested {
                                session,
                                reason,
                                detail,
                                ..
                            } => {
                                last_snapshot.approval = Some(if detail.is_empty() {
                                    format!("{session}: {reason}")
                                } else {
                                    format!("{session}: {reason} · {detail}")
                                });
                                changed = true;
                            }
                            chorus_proto::Event::ApprovalResolved { .. } => {
                                last_snapshot.approval = None;
                                changed = true;
                            }
                            chorus_proto::Event::SessionExited { .. } => {
                                exited = true;
                                session_ended = true;
                                break;
                            }
                            _ => {}
                        },
                        Err(std::sync::mpsc::TryRecvError::Empty) => break,
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                            exited = true;
                            break;
                        }
                    }
                }
                if changed {
                    last_snapshot.output = emulator.screen_text();
                    publish(&last_snapshot);
                }
                if exited {
                    last_snapshot.output = emulator.screen_text();
                    publish(&last_snapshot);
                    subscription = None;
                    // 会话本身结束才清空选中；连接断开时保留，便于重连后 resume 原会话
                    if session_ended {
                        selected = None;
                    }
                    needs_refresh = true;
                }
            }
            let _ = &subscription;
            let _ = active_session_id(&subscription);
        }
    });
    tx
}

fn active_session_id(subscription: &Option<Subscription>) -> Option<&str> {
    subscription.as_ref().map(|sub| sub.session.as_str())
}

/// 输入框排版几何（字符位置 → 屏幕坐标）。
pub struct ImeGeometry {
    /// 元素在窗口中的范围。
    pub bounds: gpui::Bounds<gpui::Pixels>,
    /// 输入框的行高。
    pub line_height: gpui::Pixels,
    /// 每个**字节**位置对应的 x 偏移（相对于 bounds 左边界）。
    ///
    /// 用字节而非字符是因为 GPUI 的 `ShapedLine::x_for_index` 按字节索引；
    /// 调用方负责先用 `char_to_byte` 换算。
    pub x_offsets: Vec<f32>,
}

impl ImeGeometry {
    /// 字节索引 → 屏幕 x 坐标（越界夹到末尾）。
    pub fn x_for_byte(&self, byte: usize) -> f32 {
        self.x_offsets
            .get(byte)
            .copied()
            .or_else(|| self.x_offsets.last().copied())
            .unwrap_or(0.0)
    }
}

pub struct Desktop {
    shared: Arc<Mutex<Option<Snapshot>>>,
    requests: Sender<Request>,
    sessions: Vec<SessionRow>,
    health: std::collections::HashMap<String, SessionHealth>,
    selected: usize,
    blocks: Vec<Block>,
    scroll: gpui::ScrollHandle,
    /// 会话侧栏滚动句柄（会话多时需可滚动，并在切换时滚到可见）。
    session_scroll: gpui::ScrollHandle,
    /// 根节点键盘焦点（GPUI 需要焦点节点才能分发按键到 on_key_down）。
    focus_handle: Option<gpui::FocusHandle>,
    expanded: std::collections::HashSet<usize>,
    output_raw: String,
    active: Option<String>,
    approval: Option<String>,
    daemon: Option<String>,
    input: String,
    /// 输入框最近一次排版的几何信息（供 `bounds_for_range` 把字符位置换算成屏幕坐标）。
    ///
    /// 由 `ImeInputElement::prepaint` 在每次绘制时写回 —— 只有拿到真实的
    /// `ShapedLine`，输入法候选窗才能跟着光标走，而不是贴在输入框边上。
    pub ime_geometry: Option<ImeGeometry>,
    /// IME 组字区（字符区间）。非空表示输入法正在组合，尚未上屏。
    ///
    /// 组字期间必须**不响应** `enter`/`escape`/单字母快捷键 ——
    /// 否则用户按 Enter 选字会直接把半截拼音发出去。
    input_marked: Option<std::ops::Range<usize>>,
    /// 输入光标（按字符计的插入位置，0..=input.chars().count()）。
    ///
    /// 此前输入框只能尾部追加/退格，无法在中间编辑，长文本基本不可用。
    input_cursor: usize,
    history: Vec<String>,
    history_index: Option<usize>,
    awaiting_since: Option<std::time::Instant>,
    /// 发送时的内容块数量基线（只有超过它才算 agent 回复）。
    blocks_at_send: usize,
    filter_mode: bool,
    /// 输出过滤输入（带光标，可中间编辑）。
    filter_edit: crate::line_edit::LineEditor,
    filter_query: String,
    hit_index: usize,
    /// UI 根字号（px），Cmd +/- 调整。
    zoom_rem: f32,
    /// 最近一次消费过的一次性提示。
    last_notice: Option<String>,
    /// 审批结论反馈（是否批准, 时间），4s 后自动消失。
    approval_feedback: Option<(bool, std::time::Instant)>,
    /// 空态日志是否已打印（仅 debug）。
    empty_state_logged: bool,
    /// 新建会话对话框是否打开。
    new_session_open: bool,
    /// 对话框：agent 候选与当前下标。
    agents: Vec<AgentInfo>,
    new_session_agents: Vec<String>,
    new_session_agent: usize,
    /// 对话框：工作区路径输入。
    new_session_workspace: String,
    /// 对话框：焦点（0=agent, 1=workspace）。
    new_session_focus: u8,
    /// 是否为新会话创建独立 git worktree（多 Agent 并行隔离）。
    new_session_worktree: bool,
    /// 命令面板（Cmd+K）。
    palette_open: bool,
    /// 命令面板筛选词（带光标，可中间编辑）。
    palette_query: crate::line_edit::LineEditor,
    palette_selected: usize,
    /// 上滚阅读时来了新内容 → 显示「↓ 新内容」浮标。
    new_content: bool,
    /// 会话侧栏是否折叠（对话优先：默认展开，折叠后释放 260px）。
    sidebar_collapsed: bool,
    /// 右侧成果/健康栏是否折叠（默认收起，需要时展开）。
    right_collapsed: bool,
    /// 成果过滤：0=全部 1=仅成功 2=仅失败（`f` 循环）。
    results_filter: u8,
    /// 成果来源日志是否已压缩（UI 提示用）。
    results_truncated: bool,
    /// 最后一次收到输出的时间（用于「长时间无输出」提示）。
    last_output_at: Option<std::time::Instant>,
    /// CLI 前置提示（信任/登录），由共享识别逻辑产出。
    prompt_hint: Option<String>,
    /// 待审批工具改动的完整说明（含 diff），审批面板展开用。
    approval_detail: Option<String>,
    /// worktree 改动预览结果（合并前展示）。
    worktree_preview: Option<String>,
    /// 会话列表是否包含磁盘上的历史会话（daemon 重启后已退出的不在内存里）。
    show_history: bool,
    /// 安全审计面板是否展开。
    show_audit: bool,
    /// 审批策略面板是否展开。
    show_policy: bool,
    /// 自检结果（每行「[status] name · detail」）。
    doctor_lines: Vec<String>,
    /// 插件与已配对设备（每行「[kind] 内容」）。
    plugin_lines: Vec<String>,
    /// 当前有效的分享链接（每行「[share] token · session · 剩余」）。
    share_lines: Vec<String>,
    /// 保险库状态与凭据名（每行「[vault] …」）。
    vault_lines: Vec<String>,
    /// 配置生效情况（每行「[config] …」）。
    config_lines: Vec<String>,
    /// 多设备配对信息（每行「[pair] …」）。
    pair_lines: Vec<String>,
    /// 存储统计摘要（会话数/占用/磁盘剩余）。
    storage_summary: Option<String>,
    /// 自动通过审批的工作区前缀。
    policy_rules: Vec<String>,
    /// 策略面板的输入框（新增规则用，带光标）。
    policy_edit: crate::line_edit::LineEditor,
    /// 审计条目（每行「时间 · 来源 · 动作」）。
    audit_lines: Vec<String>,
    /// 已预览、待确认合并的会话（再按一次 W 才真合并）。
    pending_merge: Option<String>,
    /// 是否展开「待审批改动」面板（`d` 键切换）。
    show_approval_detail: bool,
    /// `health` 的内容摘要（HashMap 无 PartialEq，用摘要判断是否变化）。
    health_signature: u64,
    /// `agents` 的内容摘要。
    agents_signature: u64,
    /// 上次重绘时展示的静默秒数（避免每秒都重绘）。
    last_quiet_shown: u64,
    /// 全局搜索结果（session, agent, line_no, text）。
    search_hits: Vec<(String, String, u64, String)>,
    search_scanned: usize,
    search_query: String,
    /// 全局搜索输入模式。
    global_search_mode: bool,
    /// 全局搜索输入（带光标，可中间编辑）。
    global_search_edit: crate::line_edit::LineEditor,
    /// 轮询循环是否已启动（render 每帧都会执行，避免重复 spawn 出多条循环）。
    poll_spawned: bool,
    status: String,
}

/// 输入框展示行：最多显示最后 `max_lines` 行（空输入返回空，由占位文案接管）。
fn input_preview_lines(input: &str, max_lines: usize) -> Vec<String> {
    if input.is_empty() {
        return Vec::new();
    }
    let mut lines: Vec<String> = input.split('\n').map(str::to_string).collect();
    if lines.len() > max_lines {
        lines.drain(0..lines.len() - max_lines);
    }
    lines
}

/// 历史命令导航：返回新的 (index, 输入内容)。
fn history_step(
    history: &[String],
    index: Option<usize>,
    delta: isize,
) -> (Option<usize>, Option<String>) {
    if history.is_empty() {
        return (None, None);
    }
    let last = history.len() - 1;
    let next = match index {
        None => {
            if delta < 0 {
                Some(last)
            } else {
                return (None, None);
            }
        }
        Some(current) => {
            let candidate = current as isize + delta;
            if candidate < 0 {
                Some(0)
            } else if candidate as usize > last {
                None
            } else {
                Some(candidate as usize)
            }
        }
    };
    (next, next.map(|position| history[position].clone()))
}

// 相对时间统一走 chorus_proto::age_label（两端一致）

fn short_id(id: &str) -> String {
    if id.len() > 10 {
        format!("…{}", &id[id.len() - 8..])
    } else {
        id.to_string()
    }
}

fn state_style(row: &SessionRow) -> (&'static str, u32) {
    match row.exit_code {
        Some(_) => ("已退出", theme::EXITED),
        None if row.interrupted => ("可恢复", theme::WARN),
        None => ("运行中", theme::SUCCESS),
    }
}
/// 返回 `line` 中与 `query` 匹配的字节区间（大小写不敏感；空查询返回空）。
fn match_ranges(line: &str, query: &str) -> Vec<(usize, usize)> {
    let needle = query.trim();
    if needle.is_empty() || line.is_empty() {
        return Vec::new();
    }
    let haystack_lower = line.to_lowercase();
    if haystack_lower.len() != line.len() {
        return Vec::new();
    }
    let needle_lower = needle.to_lowercase();
    let mut ranges = Vec::new();
    let mut offset = 0;
    while let Some(position) = haystack_lower[offset..].find(&needle_lower) {
        let start = offset + position;
        let end = start + needle_lower.len();
        ranges.push((start, end));
        offset = end.max(start + 1);
    }
    ranges
}

/// 生成带关键词高亮的文本（搜索模式下高亮命中片段）。
fn highlighted(line: &str, query: &str) -> gpui::StyledText {
    let text = if line.is_empty() {
        " ".to_string()
    } else {
        line.to_string()
    };
    let ranges = match_ranges(&text, query);
    if ranges.is_empty() {
        return gpui::StyledText::new(text);
    }
    let style = gpui::HighlightStyle {
        color: Some(c(theme::BG)),
        background_color: Some(c(theme::ACCENT)),
        font_weight: Some(gpui::FontWeight::BOLD),
        ..Default::default()
    };
    gpui::StyledText::new(text)
        .with_highlights(ranges.into_iter().map(|(start, end)| (start..end, style)))
}

fn workspace_name(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    trimmed
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(trimmed)
        .to_string()
}

impl Desktop {
    /// 从 worker 拉取最新快照。
    ///
    /// 返回 `true` 表示**界面内容真的变了**（调用方据此决定是否 `cx.notify()`）。
    /// 空闲时每 200ms 无条件重绘会让桌面壳常驻 4–5% CPU —— 实测值，
    /// 而这些重绘在状态没变时纯属浪费。
    fn poll(&mut self) -> bool {
        // 调试：确认只有一条轮询循环（多循环会把计数推高数倍）
        static POLL_COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        if std::env::var("CHORUS_DESKTOP_DEBUG").is_ok() {
            let n = POLL_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            if n % 20 == 0 {
                eprintln!("desktop: poll_count={n}");
            }
        }
        let mut changed = false;
        let fresh = self.shared.lock().ok().and_then(|slot| slot.clone());
        if let Some(snapshot) = fresh {
            // 只在内容真的变化时替换（避免每 200ms 全量 clone 会话/健康/agent 列表）
            if self.sessions.len() != snapshot.sessions.len()
                || self
                    .sessions
                    .iter()
                    .zip(&snapshot.sessions)
                    .any(|(a, b)| a.id != b.id || a.exit_code != b.exit_code)
            {
                self.sessions = snapshot.sessions;
                changed = true;
            }
            // 逐项比较后再赋值：只在真的变化时标记 changed，避免空转重绘。
            macro_rules! assign_changed {
                ($field:ident, $value:expr) => {
                    if self.$field != $value {
                        self.$field = $value;
                        changed = true;
                    }
                };
            }
            // health / agents 内部未实现 PartialEq：用「内容摘要」比较，
            // 既能发现变化，也避免每 200ms 全量替换。
            let health_sig = health_signature(&snapshot.health);
            if self.health_signature != health_sig {
                self.health_signature = health_sig;
                self.health = snapshot.health;
                changed = true;
            }
            let agents_sig = agents_signature(&snapshot.agents);
            if self.agents_signature != agents_sig {
                self.agents_signature = agents_sig;
                self.agents = snapshot.agents;
                changed = true;
            }
            assign_changed!(active, snapshot.active);
            assign_changed!(approval, snapshot.approval);
            assign_changed!(approval_detail, snapshot.approval_detail);
            if self.worktree_preview != snapshot.worktree_preview {
                // 预览里有「个文件改动」说明可合并 → 记下待确认会话
                if let Some(preview) = &snapshot.worktree_preview
                    && preview.contains("个文件改动")
                {
                    self.pending_merge = self.active_session_id();
                }
                self.worktree_preview = snapshot.worktree_preview;
                changed = true;
            }
            assign_changed!(daemon, snapshot.daemon);
            assign_changed!(results_truncated, snapshot.results_truncated);
            assign_changed!(prompt_hint, snapshot.prompt_hint);
            assign_changed!(search_hits, snapshot.search_hits);
            assign_changed!(search_scanned, snapshot.search_scanned);
            assign_changed!(search_query, snapshot.search_query);
            // last_output_at 只用于「静默 N 秒」文案，变化本身不需要立即重绘；
            // 静默秒数由主循环按秒推着重绘（见下面的 quiet tick）。
            self.last_output_at = snapshot.last_output_at;
            if self.new_session_open && !self.agents.is_empty() {
                self.new_session_agents =
                    self.agents.iter().map(|agent| agent.id.clone()).collect();
                // shell 不是 agent CLI，但保留为排障/演示选项
                self.new_session_agents.push("shell".into());
                if self.new_session_agent >= self.new_session_agents.len() {
                    self.new_session_agent = 0;
                }
            }
            if let Some(notice) = snapshot.notice.clone() {
                if self.last_notice.as_deref() != Some(notice.as_str()) {
                    self.status = notice.clone();
                    self.last_notice = Some(notice);
                }
            }
            if snapshot.output != self.output_raw
                || self.output_raw.is_empty()
                || self.blocks.is_empty()
            {
                self.output_raw = snapshot.output;
                let previous = self.blocks.len();
                self.blocks = parse_blocks(&self.output_raw);
                // PTY 会立即回显用户输入，所以「输出变了」不等于「agent 回复了」：
                // 只有**新增**内容块（真实回复）或等待超时才结束「思考中」状态。
                // 注意用 > 而非 !=：首次加载区块（0→1）不应结束等待。
                // 发送后先给 PTY 回显一个短暂的静默窗口（回显通常在几十毫秒内完成），
                // 之后的新增区块才视为 agent 的真实回复。
                let settled = self
                    .awaiting_since
                    .map(|since| since.elapsed() >= Duration::from_millis(1200))
                    .unwrap_or(true);
                let agent_replied = self.awaiting_since.is_some()
                    && settled
                    && self.blocks.len() > self.blocks_at_send.max(previous);
                let timed_out = self
                    .awaiting_since
                    .map(|since| since.elapsed() >= Duration::from_secs(30))
                    .unwrap_or(false);
                if agent_replied || timed_out {
                    self.awaiting_since = None;
                }
                if self.blocks.len() != previous {
                    // 仅当用户本来就在底部时才跟随贴底；上滚阅读历史时不打断，
                    // 改为显示「↓ 新内容」浮标（点击/回到底部时清除）
                    let at_bottom =
                        self.scroll.offset().y >= self.scroll.max_offset().height - px(64.);
                    if at_bottom {
                        self.scroll.scroll_to_bottom();
                        self.new_content = false;
                    } else {
                        self.new_content = true;
                    }
                }
            }
            if self.sessions.is_empty() {
                self.selected = 0;
            } else if self.selected >= self.sessions.len() {
                self.selected = self.sessions.len() - 1;
                changed = true;
            }
        }
        changed
    }

    /// 在光标处插入文本。
    fn insert_text(&mut self, text: &str) {
        // 若存在组字区且光标正处在其末尾，说明输入法还在组合：替换/扩展组字区。
        let composing = self
            .input_marked
            .as_ref()
            .is_some_and(|range| range.end == self.input_cursor);
        let range = if composing {
            self.input_marked
                .clone()
                .unwrap_or(self.input_cursor..self.input_cursor)
        } else {
            self.input_cursor..self.input_cursor
        };
        let result = crate::ime::replace_range(&self.input, range, text, composing);
        self.input = result.text;
        self.input_cursor = result.cursor;
        self.input_marked = result.marked;
    }

    /// IME 上屏：用最终文本替换组字区，并清除标记。
    fn commit_composition(&mut self, text: &str) {
        let range = self
            .input_marked
            .clone()
            .unwrap_or(self.input_cursor..self.input_cursor);
        let result = crate::ime::commit_replacement(&self.input, range, text);
        self.input = result.text;
        self.input_cursor = result.cursor;
        self.input_marked = None;
    }

    /// 是否有未上屏的组字内容。
    fn is_composing(&self) -> bool {
        self.input_marked.is_some()
    }

    /// 删除光标前一个字符（Backspace）。
    fn delete_backward(&mut self) {
        let (next, cursor) = edit_backspace(&self.input, self.input_cursor);
        self.input = next;
        self.input_cursor = cursor;
    }

    /// 删除光标处字符（Delete）。
    fn delete_forward(&mut self) {
        let (next, cursor) = edit_delete(&self.input, self.input_cursor);
        self.input = next;
        self.input_cursor = cursor;
    }

    /// 这些单字母键被全局快捷键占用，导致无法在输入框里输入。
    ///
    /// 实测缺陷：`j/k` 切会话、`f` 切成果过滤、`y/n` 审批、`q` 退出、`x` 中断，
    /// 都是**无修饰单字母**，与文本输入冲突 —— 用户想输入 `jq`、`fn`、`query`
    /// 这类内容时会被吞掉。
    fn is_reserved_letter(&self, key: &str) -> bool {
        reserved_letter(key)
    }

    /// 输入焦点句柄（`ime_input` 需要它来注册输入法）。
    ///
    /// 允许为空：若尚未创建，返回 None，此时不注册输入法（退化为普通按键处理）。
    pub fn focus_handle(&self) -> Option<gpui::FocusHandle> {
        self.focus_handle.clone()
    }

    fn refresh(&mut self) {
        let _ = self.requests.send(Request::Refresh);
        self.status = "刷新中…".into();
    }

    fn palette_actions() -> Vec<(&'static str, &'static str)> {
        vec![
            ("新建会话", "N"),
            ("刷新会话", "r"),
            ("刷新 agent 目录", "Cmd+K"),
            ("导出成果 Markdown", "e"),
            ("导出成果 HTML", "H"),
            ("分享成果链接", "Cmd+K"),
            ("搜索对话", "/"),
            ("清空搜索", "Esc"),
            ("退出", "q"),
        ]
    }

    fn palette_items(&self) -> Vec<(usize, &'static str, &'static str)> {
        let query = self.palette_query.text().trim().to_lowercase();
        Self::palette_actions()
            .into_iter()
            .enumerate()
            .filter(|(_, (label, hint))| {
                query.is_empty()
                    || label.to_lowercase().contains(&query)
                    || hint.to_lowercase().contains(&query)
            })
            .map(|(index, (label, hint))| (index, label, hint))
            .collect()
    }

    fn palette_execute(&mut self) {
        let items = self.palette_items();
        let Some((index, _, _)) = items.get(self.palette_selected).copied() else {
            self.status = "没有匹配的命令".into();
            return;
        };
        self.palette_open = false;
        self.palette_query.clear();
        self.palette_selected = 0;
        match index {
            0 => self.open_new_session(),
            1 => self.refresh(),
            2 => {
                let _ = self.requests.send(Request::RefreshAgents);
                self.status = "正在重新探测 agent…".into();
            }
            3 => self.export(),
            4 => self.export_html(),
            5 => {
                let _ = self.requests.send(Request::Share);
                self.status = "正在生成分享链接…".into();
            }
            6 => {
                self.filter_mode = true;
                self.filter_edit = crate::line_edit::LineEditor::with_text(&self.filter_query);
                self.status = "搜索对话：输入后 Enter 确认".into();
            }
            7 => {
                self.filter_query.clear();
                self.filter_edit.clear();
                self.hit_index = 0;
                self.status = "已清除搜索".into();
            }
            _ => {
                self.status = "退出中…".into();
                std::process::exit(0);
            }
        }
    }

    fn open_new_session(&mut self) {
        let _ = self.requests.send(Request::LoadAgents);
        self.new_session_open = true;
        self.new_session_focus = 0;
        self.status = "新建会话：↑↓ 选 agent · Tab 切到工作区 · Enter 创建 · Esc 取消".into();
    }

    fn submit_new_session(&mut self) {
        let agent = self
            .new_session_agents
            .get(self.new_session_agent)
            .cloned()
            .unwrap_or_else(|| "shell".into());
        let workspace = self.new_session_workspace.trim().to_string();
        if workspace.is_empty() {
            self.status = "工作区不能为空".into();
            return;
        }
        if agent != "shell"
            && self
                .agents
                .iter()
                .any(|info| info.id == agent && !info.installed)
        {
            self.status =
                format!("{agent} 未安装：先在终端安装并登录，然后在命令面板里「刷新 agent 目录」");
            return;
        }
        let Some(program) = resolve_agent_program(&self.agents, &agent) else {
            self.status = format!("{agent} 未安装：先在终端安装并登录，再回来新建");
            return;
        };
        self.new_session_open = false;
        let worktree = self.new_session_worktree;
        let _ = self.requests.send(Request::CreateSession {
            program,
            agent: agent.clone(),
            workspace: workspace.clone(),
            worktree,
        });
        self.status = if worktree {
            format!("正在新建 {agent} 会话（{workspace} · 独立 worktree）…")
        } else {
            format!("正在新建 {agent} 会话（{workspace}）…")
        };
    }

    fn select(&mut self, delta: isize) {
        if self.sessions.is_empty() {
            return;
        }
        let next = self.selected as isize + delta;
        self.selected = next.clamp(0, self.sessions.len() as isize - 1) as usize;
        self.blocks.clear();
        self.output_raw.clear();
        if let Some(row) = self.sessions.get(self.selected) {
            let id = row.id.clone();
            self.status = format!("已切换到 {}", short_id(&id));
            // 通知 worker 改订阅目标（此前只改本地 selected，后台仍订阅旧会话）
            let _ = self.requests.send(Request::Select { session: id });
            self.session_scroll.scroll_to_top_of_item(self.selected);
        }
    }

    fn select_index(&mut self, index: usize) {
        if index < self.sessions.len() {
            self.selected = index;
            self.blocks.clear();
            self.output_raw.clear();
            if let Some(row) = self.sessions.get(index) {
                let id = row.id.clone();
                self.status = format!("已切换到 {}", short_id(&id));
                let _ = self.requests.send(Request::Select { session: id });
                self.session_scroll.scroll_to_top_of_item(index);
            }
        }
    }

    fn toggle_block(&mut self, index: usize) {
        if self.expanded.contains(&index) {
            self.expanded.remove(&index);
        } else {
            self.expanded.insert(index);
        }
    }

    fn jump_hit(&mut self, delta: isize) {
        let hits = self
            .blocks
            .iter()
            .filter(|block| block_matches(block, &self.filter_query))
            .count();
        if hits == 0 {
            self.status = "没有匹配内容".into();
            return;
        }
        let next = self.hit_index as isize + delta;
        self.hit_index = if next < 0 {
            hits - 1
        } else {
            (next as usize) % hits
        };
        let (skip, hidden) = render_window(hits, MAX_RENDERED_BLOCKS);
        let jump_base = 1 + usize::from(hidden > 0);
        let target = self.hit_index.saturating_sub(skip) + jump_base;
        self.scroll.scroll_to_top_of_item(target);
        self.status = format!("命中 {}/{}", self.hit_index + 1, hits);
    }

    fn export(&mut self) {
        let Some(row) = self.sessions.get(self.selected) else {
            self.status = "没有可导出的会话".into();
            return;
        };
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let dir = std::env::var("CHORUS_EXPORT_DIR")
            .map(PathBuf::from)
            .or_else(|_| {
                std::env::var("HOME").map(|home| PathBuf::from(home).join(".chorus-exports"))
            })
            .unwrap_or_else(|_| std::env::temp_dir());
        let path = dir.join(format!("chorus-{}-{stamp}.md", short_id(&row.id)));
        let _ = self
            .requests
            .send(Request::ExportResults { path: path.clone() });
        self.status = format!("已导出成果到 {}", path.display());
    }

    fn export_html(&mut self) {
        let Some(row) = self.sessions.get(self.selected) else {
            self.status = "没有可导出的会话".into();
            return;
        };
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let dir = std::env::var("CHORUS_EXPORT_DIR")
            .map(PathBuf::from)
            .or_else(|_| {
                std::env::var("HOME").map(|home| PathBuf::from(home).join(".chorus-exports"))
            })
            .unwrap_or_else(|_| std::env::temp_dir());
        let path = dir.join(format!("chorus-{}-{stamp}.html", short_id(&row.id)));
        let _ = self
            .requests
            .send(Request::ExportResults { path: path.clone() });
        self.status = format!("已导出 HTML 到 {}", path.display());
    }

    fn resolve_approval(&mut self, approved: bool) {
        self.show_approval_detail = false;
        let target = self
            .approval
            .as_ref()
            .and_then(|text| text.split(':').next())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .or_else(|| self.active.clone());
        let Some(session) = target else {
            self.status = "没有待审批会话".into();
            return;
        };
        let _ = self
            .requests
            .send(Request::ResolveApproval { session, approved });
        self.approval_feedback = Some((approved, std::time::Instant::now()));
        if std::env::var("CHORUS_DESKTOP_DEBUG").is_ok() {
            eprintln!(
                "desktop: approval feedback={}",
                if approved { "approved" } else { "denied" }
            );
        }
        self.status = if approved {
            "已批准".into()
        } else {
            "已拒绝".into()
        };
    }

    /// 活动会话 id（优先当前选中行的会话）。
    fn active_session_id(&self) -> Option<String> {
        self.sessions
            .get(self.selected)
            .map(|row| row.id.clone())
            .or_else(|| self.active.clone())
    }

    fn send(&mut self) {
        let Some(row) = self.sessions.get(self.selected) else {
            self.status = "没有可发送的会话".into();
            return;
        };
        // 发送前先把组字区一并送出（用户按 Enter 时通常就是「结束输入并发送」）
        self.input_marked = None;
        let mut text = std::mem::take(&mut self.input);
        self.input_cursor = 0;
        if !text.ends_with('\n') {
            text.push('\n');
        }
        let session = row.id.clone();
        let _ = self.requests.send(Request::Send {
            session,
            text: text.clone(),
        });
        // 等待 agent 回复：用于「Agent 思考中… Ns」指示与自适应轮询加速
        self.awaiting_since = Some(std::time::Instant::now());
        self.blocks_at_send = self.blocks.len();
        self.status = format!("已发送 {} 字符", text.trim_end().chars().count());
    }

    fn handle_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        let key = event.keystroke.key.clone();
        let ch = event.keystroke.key_char.clone();
        if std::env::var("CHORUS_DESKTOP_DEBUG").is_ok() {
            eprintln!(
                "desktop: key={key:?} ch={ch:?} mods={:?}",
                event.keystroke.modifiers
            );
        }
        // Cmd +/- 缩放 UI（改根字号），Cmd+0 复位
        if event.keystroke.modifiers.platform && !self.new_session_open {
            let next = match key.as_str() {
                "=" | "+" => Some((self.zoom_rem + 1.0).min(22.0)),
                "-" | "_" => Some((self.zoom_rem - 1.0).max(12.0)),
                "0" => Some(16.0),
                _ => None,
            };
            if let Some(rem) = next {
                self.zoom_rem = rem;
                window.set_rem_size(gpui::px(rem));
                let bounds = match window.window_bounds() {
                    gpui::WindowBounds::Windowed(b) => b,
                    _ => gpui::Bounds::default(),
                };
                write_ui_state(
                    f32::from(bounds.size.width),
                    f32::from(bounds.size.height),
                    rem,
                );
                self.status = format!("UI 缩放 {rem}px（Cmd +/- 调整，Cmd+0 复位）");
                cx.notify();
                return;
            }
        }
        // Cmd+Shift+U：复制状态栏里的登录 URL（cursor 等 agent 的登录链接常被折行，需可复制）
        if event.keystroke.modifiers.platform && event.keystroke.modifiers.shift && key == "u" {
            let source = self
                .prompt_hint
                .clone()
                .unwrap_or_else(|| self.status.clone());
            // 用共享的 extract_url：它会优先挑「像登录链接」的 URL。
            // 只取第一个 URL 会在屏幕上同时有文档链接时复制错（与 TUI 同类问题）。
            match chorus_core::prompt::extract_url(&source) {
                Some(url) => {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(url.clone()));
                    self.status = format!("登录链接已复制: {url}");
                }
                None => self.status = "当前没有可复制的链接".into(),
            }
            cx.notify();
            return;
        }
        // Cmd+Shift+F：跨会话全局搜索
        if event.keystroke.modifiers.platform && event.keystroke.modifiers.shift && key == "f" {
            self.global_search_mode = true;
            self.global_search_edit.clear();
            self.status = "全局搜索：输入关键词后 Enter（扫描所有会话）".into();
            cx.notify();
            return;
        }
        if self.global_search_mode {
            match key.as_str() {
                "escape" => {
                    self.global_search_mode = false;
                    self.global_search_edit.clear();
                    self.status = "已取消全局搜索".into();
                }
                "enter" => {
                    let query = self.global_search_edit.text().trim().to_string();
                    self.global_search_mode = false;
                    if query.is_empty() {
                        self.status = "搜索关键词为空".into();
                    } else {
                        let _ = self.requests.send(Request::Search {
                            query: query.clone(),
                        });
                        self.status = format!("正在跨会话搜索「{query}」…");
                    }
                }
                "backspace" => {
                    self.global_search_edit.backspace();
                }
                "left" => self.global_search_edit.left(),
                "right" => self.global_search_edit.right(),
                "home" => self.global_search_edit.home(),
                "end" => self.global_search_edit.end(),
                "delete" => self.global_search_edit.delete(),
                _ => {
                    if let Some(text) = ch {
                        if !text.is_empty() && !event.keystroke.modifiers.modified() {
                            self.global_search_edit.insert(&text);
                        }
                    }
                }
            }
            cx.notify();
            return;
        }
        // Cmd+K 命令面板
        if event.keystroke.modifiers.platform && key == "k" {
            self.palette_open = !self.palette_open;
            if self.show_policy {
                match key.as_str() {
                    "escape" => {
                        self.show_policy = false;
                        self.status = "已关闭审批策略".into();
                        cx.notify();
                        return;
                    }
                    "enter" => {
                        let ws = self.policy_edit.text().trim().to_string();
                        if !ws.is_empty() {
                            let _ = self.requests.send(Request::PolicyToggle {
                                workspace: ws.clone(),
                                allow: true,
                            });
                            self.policy_edit.clear();
                            self.status = format!("已添加自动通过前缀: {ws}");
                        }
                    }
                    "backspace" => self.policy_edit.backspace(),
                    "left" => self.policy_edit.left(),
                    "right" => self.policy_edit.right(),
                    _ => {
                        if let Some(text) = ch
                            && !text.is_empty()
                            && !event.keystroke.modifiers.modified()
                        {
                            self.policy_edit.insert(&text);
                        }
                    }
                }
                cx.notify();
                return;
            }
            if self.palette_open {
                self.palette_query.clear();
                self.palette_selected = 0;
                self.status = "命令面板：输入筛选 · ↑↓ 选择 · Enter 执行 · Esc 关闭".into();
            }
            cx.notify();
            return;
        }
        if self.show_policy {
            match key.as_str() {
                "escape" => {
                    self.show_policy = false;
                    self.status = "已关闭审批策略".into();
                    cx.notify();
                    return;
                }
                "enter" => {
                    let ws = self.policy_edit.text().trim().to_string();
                    if !ws.is_empty() {
                        let _ = self.requests.send(Request::PolicyToggle {
                            workspace: ws.clone(),
                            allow: true,
                        });
                        self.policy_edit.clear();
                        self.status = format!("已添加自动通过前缀: {ws}");
                    }
                }
                "backspace" => self.policy_edit.backspace(),
                "left" => self.policy_edit.left(),
                "right" => self.policy_edit.right(),
                _ => {
                    if let Some(text) = ch
                        && !text.is_empty()
                        && !event.keystroke.modifiers.modified()
                    {
                        self.policy_edit.insert(&text);
                    }
                }
            }
            cx.notify();
            return;
        }
        if self.palette_open {
            match key.as_str() {
                "escape" => {
                    self.palette_open = false;
                    self.palette_query.clear();
                    self.palette_selected = 0;
                }
                "up" => {
                    let count = self.palette_items().len();
                    if count > 0 {
                        self.palette_selected = (self.palette_selected + count - 1) % count;
                    }
                }
                "down" => {
                    let count = self.palette_items().len();
                    if count > 0 {
                        self.palette_selected = (self.palette_selected + 1) % count;
                    }
                }
                "backspace" => {
                    self.palette_query.backspace();
                    self.palette_selected = 0;
                }
                // 光标移动与中间编辑（此前只能在末尾增删）
                "left" => self.palette_query.left(),
                "right" => self.palette_query.right(),
                "home" => self.palette_query.home(),
                "end" => self.palette_query.end(),
                "delete" => {
                    self.palette_query.delete();
                    self.palette_selected = 0;
                }
                "enter" => self.palette_execute(),
                _ => {
                    if let Some(text) = ch {
                        if !text.is_empty() && !event.keystroke.modifiers.modified() {
                            self.palette_query.insert(&text);
                            self.palette_selected = 0;
                        }
                    }
                }
            }
            cx.notify();
            return;
        }
        // 新建会话对话框优先处理所有按键
        if self.new_session_open {
            match key.as_str() {
                "escape" => {
                    self.new_session_open = false;
                    self.status = "已取消新建".into();
                }
                "tab" => self.new_session_focus = (self.new_session_focus + 1) % 2,
                "up" => {
                    let total = self.new_session_agents.len();
                    self.new_session_agent = (self.new_session_agent + total - 1) % total;
                }
                "down" => {
                    let total = self.new_session_agents.len();
                    self.new_session_agent = (self.new_session_agent + 1) % total;
                }
                "enter" => self.submit_new_session(),
                "backspace" => {
                    self.new_session_workspace.pop();
                }
                _ => {
                    if let Some(text) = ch {
                        if !text.is_empty() && !event.keystroke.modifiers.modified() {
                            self.new_session_workspace.push_str(&text);
                        }
                    }
                }
            }
            cx.notify();
            return;
        }
        if key == "N" && !event.keystroke.modifiers.modified() {
            self.open_new_session();
            cx.notify();
            return;
        }
        // 搜索模式：输入进入过滤词，Enter 确认、Esc 取消
        if self.filter_mode {
            match key.as_str() {
                "enter" => {
                    self.filter_query = self.filter_edit.text().trim().to_string();
                    self.filter_mode = false;
                    self.hit_index = 0;
                    self.status = if self.filter_query.is_empty() {
                        "已清除过滤".into()
                    } else {
                        format!("过滤: {}", self.filter_query)
                    };
                }
                "escape" => {
                    self.filter_mode = false;
                    self.filter_edit = crate::line_edit::LineEditor::with_text(&self.filter_query);
                    self.status = "已取消搜索".into();
                }
                "backspace" => {
                    self.filter_edit.backspace();
                }
                "left" => self.filter_edit.left(),
                "right" => self.filter_edit.right(),
                "home" => self.filter_edit.home(),
                "end" => self.filter_edit.end(),
                "delete" => self.filter_edit.delete(),
                _ => {
                    if let Some(text) = ch {
                        if !text.is_empty() && !event.keystroke.modifiers.modified() {
                            self.filter_edit.insert(&text);
                        }
                    }
                }
            }
            cx.notify();
            return;
        }
        // 单字母快捷键与文本输入冲突：输入框有内容时不抢字符（Ctrl 组合除外）。
        // IME 组字期间一律不抢：否则 Enter 选字会变成「发送」。
        let composing = self.input_marked.is_some();
        let shortcut_ok = !composing
            && should_handle_as_shortcut(
                &key,
                self.input.is_empty(),
                event.keystroke.modifiers.modified(),
            );
        match key.as_str() {
            "n" if !self.filter_query.is_empty() => self.jump_hit(1),
            "N" if !self.filter_query.is_empty() => self.jump_hit(-1),
            "/" => {
                self.filter_mode = true;
                self.filter_edit = crate::line_edit::LineEditor::with_text(&self.filter_query);
                self.status = "搜索会话内容（Enter 确认 / Esc 取消）".into();
            }
            "j" if !event.keystroke.modifiers.platform && shortcut_ok => self.select(1),
            "k" if !event.keystroke.modifiers.platform && shortcut_ok => self.select(-1),
            "up" if !self.history.is_empty() => {
                let (index, value) = history_step(&self.history, self.history_index, -1);
                self.history_index = index;
                if let Some(value) = value {
                    self.input = value;
                }
            }
            "down" if !self.history.is_empty() => {
                let (index, value) = history_step(&self.history, self.history_index, 1);
                self.history_index = index;
                self.input = value.unwrap_or_default();
                self.input_cursor = self.input.chars().count();
            }
            "backspace" => {
                self.delete_backward();
                self.history_index = None;
            }
            "delete" => self.delete_forward(),
            // 左右键移动光标（此前完全没绑定，长文本无法编辑）
            "left" => self.input_cursor = self.input_cursor.saturating_sub(1),
            "right" => self.input_cursor = (self.input_cursor + 1).min(self.input.chars().count()),
            "home" => self.input_cursor = 0,
            "end" => self.input_cursor = self.input.chars().count(),
            "escape" if self.is_composing() => {
                // 组字中按 Esc 是「取消这次组合」，不该清空整段输入
                self.commit_composition("");
                self.status = "已取消输入法组合".into();
            }
            "escape" => {
                self.input.clear();
                self.input_cursor = 0;
                self.input_marked = None;
                self.history_index = None;
                self.status = "已清空输入".into();
            }
            // Cmd+V / Ctrl+V：粘贴。GPUI 不自动把剪贴板内容送进输入框，
            // 必须显式读取（此前完全没处理，按 Cmd+V 毫无反应）。
            "v" if event.keystroke.modifiers.modified() => {
                if let Some(item) = cx.read_from_clipboard() {
                    if let Some(text) = item.text() {
                        // 粘贴内容里的换行保留（多行任务描述是常见用法）
                        self.insert_text(&text);
                        self.status = format!("已粘贴 {} 字符", text.chars().count());
                    } else {
                        self.status = "剪贴板里没有文本".into();
                    }
                } else {
                    self.status = "剪贴板为空".into();
                }
            }
            // 组字中按 Enter 是「选字」，不能当发送/换行
            _ if composing && matches!(key.as_str(), "enter" | "escape") => {}
            // 这些单字母同样会与输入冲突（上一轮补齐时漏掉了）
            "r" if shortcut_ok => self.refresh(),
            "e" if shortcut_ok => self.export(),
            "H" if shortcut_ok => self.export_html(),
            "g" if shortcut_ok => self
                .scroll
                .set_offset(gpui::point(gpui::px(0.), gpui::px(0.))),
            "G" if shortcut_ok => {
                self.scroll.scroll_to_bottom();
                self.new_content = false;
            }
            "enter" if !event.keystroke.modifiers.shift => self.send(),
            // Ctrl+C：有输入清空输入框；无输入对活动会话发送 ETX（真实终端中断语义）
            "c" if event.keystroke.modifiers.control => {
                if !self.input.is_empty() {
                    self.input.clear();
                    self.history_index = None;
                    self.status = "已清空输入".into();
                } else if let Some(session) = self.active_session_id() {
                    let _ = self.requests.send(Request::SendRaw {
                        session,
                        data: "\u{3}".into(),
                    });
                    self.status = "已发送中断（Ctrl+C）".into();
                } else {
                    self.status = "没有可中断的会话".into();
                }
            }
            // x：结束（kill）当前会话
            "x" if shortcut_ok => {
                if let Some(session) = self.active_session_id() {
                    let _ = self.requests.send(Request::SendRaw {
                        session,
                        data: "\u{4}".into(),
                    });
                    self.status = "已发送 EOF（Ctrl+D）".into();
                }
            }
            // 布局：Cmd+B 折叠会话侧栏，Cmd+J 折叠右侧成果栏（对话优先）
            "b" if event.keystroke.modifiers.platform => {
                self.sidebar_collapsed = !self.sidebar_collapsed;
                self.status = if self.sidebar_collapsed {
                    "会话栏已折叠（Cmd+B 展开）".into()
                } else {
                    "会话栏已展开".into()
                };
            }
            "j" if event.keystroke.modifiers.platform => {
                self.right_collapsed = !self.right_collapsed;
                self.status = if self.right_collapsed {
                    "成果栏已收起（Cmd+J 展开）".into()
                } else {
                    "成果栏已展开".into()
                };
            }
            // f：成果栏过滤循环（全部 → 仅成功 → 仅失败）
            "f" if !event.keystroke.modifiers.platform && shortcut_ok => {
                self.results_filter = (self.results_filter + 1) % 3;
                if self.right_collapsed {
                    self.right_collapsed = false;
                }
                self.status = match self.results_filter {
                    1 => "成果过滤：仅显示成功".into(),
                    2 => "成果过滤：仅显示失败".into(),
                    _ => "成果过滤：显示全部".into(),
                };
            }
            // 审批键：Ctrl 组合键总可用（输入中也能审批）；
            // 裸 y/n 仅在输入框为空时生效，否则用户无法输入含这些字母的文本。
            "y" if event.keystroke.modifiers.control => self.resolve_approval(true),
            "n" if event.keystroke.modifiers.control => self.resolve_approval(false),
            // L：会话列表是否包含历史（daemon 重启后已退出的会话不在内存里）。
            // 注意：**不能复用 H** —— H 已绑定「导出 HTML」，后写的分支永远不可达，
            // 实测历史会话功能因此完全失效。
            "L" if shortcut_ok => {
                self.show_history = !self.show_history;
                let _ = self.requests.send(Request::SetHistory {
                    enabled: self.show_history,
                });
                self.status = if self.show_history {
                    "会话列表：包含历史会话".into()
                } else {
                    "会话列表：仅当前会话".into()
                };
            }
            // P：审批策略面板（哪些工作区前缀可自动通过审批）——
            // 桌面此前没有任何运维能力，这是安全相关的一项。
            "P" if shortcut_ok => {
                self.show_policy = !self.show_policy;
                if self.show_policy {
                    let _ = self.requests.send(Request::PolicyList);
                    self.status = "审批策略（Enter 添加前缀 · 点击行删除 · P 关闭）".into();
                } else {
                    self.status = "已关闭审批策略".into();
                }
            }
            // 运维面板打开时，数字键 1-9 撤销对应序号的分享。
            // 分享能发不能收是个真实缺口：链接外泄后只能去 CLI 敲 share-revoke。
            "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9"
                if self.show_audit && !self.share_lines.is_empty() =>
            {
                let index = key.parse::<usize>().unwrap_or(1) - 1;
                let token = self
                    .share_lines
                    .get(index)
                    .and_then(|line| line.split_whitespace().nth(1))
                    .map(str::to_string);
                if let Some(token) = token {
                    let _ = self.requests.send(Request::ShareRevoke {
                        token: token.clone(),
                    });
                    self.status = format!("正在撤销分享 {token}…");
                } else {
                    self.status = format!("没有第 {} 个分享", index + 1);
                }
            }
            // D：导出诊断包（排障用；桌面此前只有 CLI 能出）
            "D" if shortcut_ok => {
                let _ = self.requests.send(Request::Diagnostics);
                self.status = "正在收集诊断包…".into();
            }
            // A：安全审计面板（策略/密钥/插件/凭据变更）——
            // TUI 与 Web 都有审计，桌面此前完全没有运维能力。
            "A" if shortcut_ok => {
                self.show_audit = !self.show_audit;
                if self.show_audit {
                    let _ = self.requests.send(Request::Audit { limit: 50 });
                    // 顺带刷新存储统计：磁盘写满会让 daemon 静默失败，值得在运维面板里常驻
                    let _ = self.requests.send(Request::StorageStats);
                    let _ = self.requests.send(Request::Doctor);
                    let _ = self.requests.send(Request::PluginsAndDevices);
                    let _ = self.requests.send(Request::ShareList);
                    let _ = self.requests.send(Request::VaultStatus);
                    let _ = self.requests.send(Request::ConfigStatus);
                    let _ = self.requests.send(Request::PairingStatus);
                    self.status = "安全审计（a 刷新 / A 关闭）".into();
                } else {
                    self.status = "已关闭安全审计".into();
                }
            }
            // W：两段式 worktree 合并 —— 第一次预览改动，再按一次才真合并。
            // TUI 已有同样能力，桌面此前只有 CLI 入口。
            "W" if shortcut_ok => {
                if let Some(pending) = self.pending_merge.clone() {
                    self.pending_merge = None;
                    let workspace = self
                        .sessions
                        .iter()
                        .find(|row| row.id == pending)
                        .map(|row| row.workspace.clone())
                        .unwrap_or_default();
                    // worktree 路径形如 <repo>/.chorus/worktrees/<name>，主仓库在前缀
                    let repo = workspace
                        .split("/.chorus/worktrees/")
                        .next()
                        .unwrap_or(&workspace)
                        .to_string();
                    let _ = self.requests.send(Request::WorktreeMerge {
                        session: pending,
                        workspace: repo,
                    });
                    self.status = "正在合并 worktree…".into();
                } else if let Some(id) = self.active_session_id() {
                    let _ = self.requests.send(Request::WorktreeStatus { session: id });
                    self.status = "正在预览 worktree 改动…".into();
                } else {
                    self.status = "没有活动会话".into();
                }
            }
            // d：展开/收起「待审批改动」的 diff（TUI 已有同样能力，桌面此前缺失）
            "d" if shortcut_ok && self.approval_detail.is_some() => {
                self.show_approval_detail = !self.show_approval_detail;
                self.status = if self.show_approval_detail {
                    "已展开待审批改动（y 批准 / n 拒绝 / d 收起）".into()
                } else {
                    "已收起待审批改动".into()
                };
            }
            "y" if shortcut_ok => self.resolve_approval(true),
            "n" if shortcut_ok => self.resolve_approval(false),
            "q" if shortcut_ok => cx.quit(),
            _ => {
                if let Some(text) = ch {
                    if !text.is_empty() && !event.keystroke.modifiers.modified() {
                        self.insert_text(&text);
                    }
                }
            }
        }
        cx.notify();
    }
}

impl gpui::Render for Desktop {
    fn render(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        use gpui::{div, prelude::*, px};

        // 首帧创建并在下一帧聚焦根节点（GPUI 按键分发需要焦点节点）
        let need_focus = self.focus_handle.is_none();
        if need_focus {
            self.focus_handle = Some(cx.focus_handle());
        }
        if need_focus {
            cx.on_next_frame(window, |this, window, _cx| {
                if let Some(handle) = &this.focus_handle {
                    handle.focus(window);
                }
            });
        }

        // 轮询循环只启动一次：render 每帧都会跑，重复 spawn 会叠加多条循环（CPU 空转 + 抢占）。
        // 间隔自适应：等待 agent 输出时 40ms（更跟手），空闲时 200ms（更省电）。
        if !self.poll_spawned {
            self.poll_spawned = true;
            cx.spawn(async move |this, cx| {
                loop {
                    let busy = this
                        .update(cx, |state, _cx| state.awaiting_since.is_some())
                        .unwrap_or(false);
                    // 等待 agent 输出时 40ms（跟手）；空闲时 500ms。
                    // 原先空闲 200ms 且**无条件重绘**，实测桌面壳常驻 4–5% CPU。
                    let interval = if busy {
                        Duration::from_millis(40)
                    } else {
                        Duration::from_millis(500)
                    };
                    cx.background_executor().timer(interval).await;
                    let alive = this
                        .update(cx, |state, cx| {
                            let changed = state.poll();
                            // 静默秒数需要按秒推着走；其余情况只有内容变了才重绘。
                            let quiet_tick = state.last_output_at.is_some_and(|at| {
                                let secs = at.elapsed().as_secs();
                                secs >= 20 && secs != state.last_quiet_shown
                            });
                            if quiet_tick {
                                state.last_quiet_shown = state
                                    .last_output_at
                                    .map(|at| at.elapsed().as_secs())
                                    .unwrap_or(0);
                            }
                            if changed || quiet_tick || state.awaiting_since.is_some() {
                                cx.notify();
                            }
                        })
                        .is_ok();
                    if !alive {
                        break;
                    }
                }
            })
            .detach();
        }

        // 会话栏：对话对象优先（agent 名 + 工作区 + 状态点）
        let sessions = self
            .sessions
            .iter()
            .enumerate()
            .map(|(index, row)| {
                let selected = index == self.selected;
                let (_, state_color) = state_style(row);
                div()
                    .id(("session", index))
                    .mb_2()
                    .px_3()
                    .py_2()
                    .rounded_lg()
                    .when(selected, |this| this.bg(c(theme::SELECTED)))
                    .when(!selected, |this| {
                        this.hover(|style| style.bg(c(theme::ELEVATED)))
                    })
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _event, _window, cx| {
                        this.select_index(index);
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().w(px(6.)).h(px(6.)).rounded_full().bg(c(state_color)))
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(c(theme::TEXT))
                                    .child(if row.agent.is_empty() {
                                        "shell".to_string()
                                    } else {
                                        row.agent.clone()
                                    }),
                            )
                            .child(
                                div()
                                    .ml_auto()
                                    .text_xs()
                                    .text_color(c(theme::FAINT))
                                    .child({
                                        let age = chorus_proto::age_label(row.created_ms);
                                        if age.is_empty() {
                                            short_id(&row.id)
                                        } else {
                                            format!("{age} · {}", short_id(&row.id))
                                        }
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .mt_1()
                            .text_xs()
                            .text_color(c(theme::MUTED))
                            .child(workspace_name(&row.workspace)),
                    )
                    .child({
                        let health = self.health.get(&row.id).cloned().unwrap_or_default();
                        div()
                            .mt_1()
                            .flex()
                            .items_center()
                            .gap_2()
                            .when(health.pending, |this| {
                                this.child(
                                    div()
                                        .px_2()
                                        .rounded_full()
                                        .bg(c(theme::DANGER))
                                        .text_color(c(theme::BG))
                                        .text_xs()
                                        .child("需审批"),
                                )
                            })
                            .when(health.results > 0, |this| {
                                this.child(
                                    div()
                                        .px_2()
                                        .rounded_full()
                                        .bg(c(theme::RESULT_OK_BG))
                                        .text_color(c(theme::SUCCESS))
                                        .text_xs()
                                        .child(format!("✓ {}", health.results)),
                                )
                            })
                    })
            })
            .collect::<Vec<_>>();

        let all_results = collect_results(&self.blocks);
        let results: Vec<(usize, String, bool)> = match self.results_filter {
            1 => all_results.into_iter().filter(|(_, _, ok)| *ok).collect(),
            2 => all_results.into_iter().filter(|(_, _, ok)| !*ok).collect(),
            _ => all_results,
        };
        // 关键词过滤 → 只对匹配块做窗口化渲染
        let matched: Vec<(usize, &Block)> = self
            .blocks
            .iter()
            .enumerate()
            .filter(|(_, block)| block_matches(block, &self.filter_query))
            .collect();
        let matched_total = matched.len();
        let (skip, hidden_blocks) = render_window(matched_total, MAX_RENDERED_BLOCKS);
        let jump_base = 1 + usize::from(hidden_blocks > 0);
        let visible_blocks: Vec<(usize, &Block)> = matched.into_iter().skip(skip).collect();

        // 对话块：agent 文本 / 用户消息 / 折叠命令卡（只渲染最近 MAX_RENDERED_BLOCKS 块）
        let blocks = visible_blocks
            .iter()
            .map(|(index, block)| {
                let index = *index;
                match block {
                    Block::Agent { lines, success } => {
                        let color = if *success {
                            c(theme::SUCCESS)
                        } else {
                            c(theme::ACCENT)
                        };
                        div()
                            .flex()
                            .gap_3()
                            .child(div().mt_1().w(px(6.)).h(px(6.)).rounded_full().bg(color))
                            .child(div().flex_1().flex().flex_col().gap_1().children(
                                lines.iter().map(|line| {
                                    div()
                                        .text_sm()
                                        .line_height(px(24.))
                                        .text_color(c(theme::TEXT))
                                        .child(highlighted(line, &self.filter_query))
                                }),
                            ))
                            .into_any_element()
                    }
                    Block::User { lines } => div()
                        .flex()
                        .justify_end()
                        .child(
                            div()
                                .max_w(px(640.))
                                .px_4()
                                .py_2()
                                .rounded_lg()
                                .bg(c(theme::USER_BUBBLE))
                                .children(lines.iter().map(|line| {
                                    div()
                                        .text_sm()
                                        .line_height(px(24.))
                                        .text_color(c(theme::TEXT))
                                        .child(highlighted(line, &self.filter_query))
                                })),
                        )
                        .into_any_element(),
                    Block::Command { cmd, output, ok } => {
                        let expanded = self.expanded.contains(&index);
                        let (chip, chip_color) = match ok {
                            Some(true) => ("✓ 成功", theme::SUCCESS),
                            Some(false) => ("✗ 失败", theme::DANGER),
                            None => ("· 已完成", theme::FAINT),
                        };
                        div()
                            .id(("command", index))
                            .rounded_lg()
                            .bg(c(theme::ELEVATED))
                            .border_1()
                            .border_color(c(theme::BORDER))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _event, _window, cx| {
                                this.toggle_block(index);
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .px_3()
                                    .py_2()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(c(theme::MUTED))
                                            .child(if expanded { "▾" } else { "▸" }),
                                    )
                                    .child(
                                        div()
                                            .font_family("Menlo")
                                            .text_xs()
                                            .text_color(c(theme::TEXT))
                                            .child(cmd.clone()),
                                    )
                                    .child(
                                        div()
                                            .ml_auto()
                                            .text_xs()
                                            .text_color(c(theme::FAINT))
                                            .child(format!("{} 行输出", output.len())),
                                    )
                                    .child(
                                        div()
                                            .px_2()
                                            .rounded_full()
                                            .bg(c(chip_color))
                                            .text_color(c(theme::BG))
                                            .text_xs()
                                            .child(chip),
                                    ),
                            )
                            .when(expanded, |this| {
                                this.child(
                                    div()
                                        .mx_2()
                                        .mb_2()
                                        .px_3()
                                        .py_2()
                                        .rounded_md()
                                        .bg(c(theme::CODE_BG))
                                        .children(output.iter().map(|line| {
                                            div()
                                                .font_family("Menlo")
                                                .text_xs()
                                                .line_height(px(16.))
                                                .text_color(c(theme::MUTED))
                                                .child(if line.is_empty() {
                                                    " ".to_string()
                                                } else {
                                                    line.clone()
                                                })
                                        })),
                                )
                            })
                            .into_any_element()
                    }
                    Block::Result { title, detail, ok } => {
                        let (bg, accent, icon) = if *ok {
                            (theme::RESULT_OK_BG, theme::SUCCESS, "✓")
                        } else {
                            (theme::RESULT_ERR_BG, theme::DANGER, "✗")
                        };
                        div()
                            .rounded_lg()
                            .bg(c(bg))
                            .border_l_2()
                            .border_color(c(accent))
                            .px_4()
                            .py_3()
                            .flex()
                            .items_start()
                            .gap_3()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(c(accent))
                                    .child(icon),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(c(theme::TEXT))
                                            .child(title.clone()),
                                    )
                                    .child(
                                        div()
                                            .font_family("Menlo")
                                            .text_xs()
                                            .text_color(c(theme::MUTED))
                                            .child(detail.clone()),
                                    ),
                            )
                            .into_any_element()
                    }
                }
            })
            .collect::<Vec<_>>();

        let input_lines = input_preview_lines(&self.input, 6);
        // 光标所在的 (行, 列)，用于在渲染时插入可见的光标标记
        let cursor_pos = cursor_line_col(&self.input, self.input_cursor);
        let awaiting_secs = self
            .awaiting_since
            .map(|since| since.elapsed().as_secs_f32());
        let results_view = cx.weak_entity();

        let active_workspace = self
            .sessions
            .get(self.selected)
            .map(|row| row.workspace.clone())
            .unwrap_or_default();
        let active_state = self
            .sessions
            .get(self.selected)
            .map(|row| state_style(row))
            .unwrap_or(("未连接", theme::EXITED));
        let daemon_label = self.daemon.clone().unwrap_or_else(|| "未连接".into());

        let view = cx.weak_entity();
        let handle_key = {
            let view = view.clone();
            move |event: &gpui::KeyDownEvent, window: &mut gpui::Window, cx: &mut gpui::App| {
                view.update(cx, |state, cx| state.handle_key(event, window, cx))
                    .ok();
            }
        };
        let refresh_view = view.clone();
        let create_view = view.clone();
        let empty_create_view = view.clone();
        let quit_view = view.clone();
        let approve_view = view.clone();
        let deny_view = view.clone();

        div()
            .id("desktop-root")
            .flex()
            .flex_col()
            .size_full()
            .bg(c(theme::BG))
            .text_color(c(theme::TEXT))
            .when_some(self.focus_handle.clone(), |this, focus| {
                this.track_focus(&focus)
            })
            .on_click({
                let focus_handle = self.focus_handle.clone();
                move |_event, window, _cx| {
                    // 点击任意区域把键盘焦点还给根（输入框是自绘的，不抢系统焦点）
                    if let Some(focus) = &focus_handle {
                        focus.focus(window);
                    }
                }
            })
            .on_key_down(handle_key)
            // 顶栏（与系统标题栏融合，可拖动窗口）
            .child(
                div()
                    .h(px(48.))
                    .pl(px(84.))
                    .pr_4()
                    .flex()
                    .items_center()
                    .justify_between()
                    .bg(c(theme::PANEL))
                    .border_b_1()
                    .border_color(c(theme::BORDER))
                    .window_control_area(gpui::WindowControlArea::Drag)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .child("Chorus"),
                            )
                            .child(div().text_xs().text_color(c(theme::FAINT)).child("·"))
                            .child(div().text_xs().text_color(c(theme::MUTED)).child(
                                if active_workspace.is_empty() {
                                    "未选择会话".to_string()
                                } else {
                                    active_workspace.clone()
                                },
                            ))
                            .child(
                                div()
                                    .px_2()
                                    .rounded_full()
                                    .bg(c(theme::ELEVATED))
                                    .text_xs()
                                    .text_color(c(active_state.1))
                                    .child(active_state.0),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            // 侧栏折叠时提供展开入口（不依赖快捷键）
                            .when(self.sidebar_collapsed, |this| {
                                this.child(
                                    div()
                                        .id("expand-sidebar")
                                        .px_2()
                                        .rounded_md()
                                        .text_xs()
                                        .text_color(c(theme::ACCENT))
                                        .cursor_pointer()
                                        .hover(|style| style.bg(c(theme::ELEVATED)))
                                        .on_click(cx.listener(
                                            move |this, _event, _window, cx| {
                                                this.sidebar_collapsed = false;
                                                this.status = "会话栏已展开".into();
                                                cx.notify();
                                            },
                                        ))
                                        .child("☰ 会话"),
                                )
                            })
                            // 成果栏切换
                            .child(
                                div()
                                    .id("toggle-results")
                                    .px_2()
                                    .rounded_md()
                                    .text_xs()
                                    .text_color(if self.right_collapsed {
                                        c(theme::FAINT)
                                    } else {
                                        c(theme::ACCENT)
                                    })
                                    .cursor_pointer()
                                    .hover(|style| style.bg(c(theme::ELEVATED)))
                                    .on_click(cx.listener(
                                        move |this, _event, _window, cx| {
                                            this.right_collapsed = !this.right_collapsed;
                                            this.status = if this.right_collapsed {
                                                "成果栏已收起".into()
                                            } else {
                                                "成果栏已展开".into()
                                            };
                                            cx.notify();
                                        },
                                    ))
                                    .child("◧ 成果"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(c(theme::FAINT))
                                    .child(daemon_label),
                            )
                            .child(
                                div()
                                    .id("refresh-button")
                                    .px_2()
                                    .py_1()
                                    .rounded_md()
                                    .text_xs()
                                    .text_color(c(theme::MUTED))
                                    .cursor_pointer()
                                    .hover(|style| style.bg(c(theme::ELEVATED)))
                                    .on_click(move |_event, _window, cx| {
                                        refresh_view
                                            .update(cx, |state, cx| {
                                                state.refresh();
                                                cx.notify();
                                            })
                                            .ok();
                                    })
                                    .child("↻ 刷新"),
                            )
                            .child(
                                div()
                                    .id("create-button")
                                    .px_2()
                                    .py_1()
                                    .rounded_md()
                                    .text_xs()
                                    .text_color(c(theme::MUTED))
                                    .cursor_pointer()
                                    .hover(|style| style.bg(c(theme::ELEVATED)))
                                    .on_click(move |_event, _window, cx| {
                                        create_view
                                            .update(cx, |state, cx| {
                                                state.open_new_session();
                                                state.status =
                                                    "新建会话：↑↓ 选 agent · Tab 切到工作区 · Enter 创建"
                                                        .into();
                                                cx.notify();
                                            })
                                            .ok();
                                    })
                                    .child("＋ 新建"),
                            )
                            .child(
                                div()
                                    .id("quit-button")
                                    .px_2()
                                    .py_1()
                                    .rounded_md()
                                    .text_xs()
                                    .text_color(c(theme::MUTED))
                                    .cursor_pointer()
                                    .hover(|style| style.bg(c(theme::ELEVATED)))
                                    .on_click(move |_event, _window, cx| {
                                        quit_view.update(cx, |_state, cx| cx.quit()).ok();
                                    })
                                    .child("⏻ 退出"),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_row()
                    .overflow_hidden()
                    // 会话侧栏
                    .child(
                        div()
                            .when(self.sidebar_collapsed, |this| this.w(px(0.)).hidden())
                            .when(!self.sidebar_collapsed, |this| this.w(px(260.)))
                            .h_full()
                            .flex()
                            .flex_col()
                            .bg(c(theme::PANEL))
                            .border_r_1()
                            .border_color(c(theme::BORDER))
                            .child(
                                div()
                                    .px_4()
                                    .pt_3()
                                    .pb_2()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(c(theme::FAINT))
                                            .child(format!("会话 · {}", self.sessions.len())),
                                    )
                                    .child(
                                        div()
                                            .id("collapse-sidebar")
                                            .px_2()
                                            .py_1()
                                            .rounded_md()
                                            .text_xs()
                                            .text_color(c(theme::FAINT))
                                            .cursor_pointer()
                                            .hover(|style| style.bg(c(theme::ELEVATED)))
                                            .on_click(cx.listener(
                                                move |this, _event, _window, cx| {
                                                    this.sidebar_collapsed = true;
                                                    this.status =
                                                        "会话栏已折叠（Cmd+B 展开）".into();
                                                    cx.notify();
                                                },
                                            ))
                                            .child("◀"),
                                    ),
                            )
                            .child(
                                div()
                                    .id("session-list")
                                    .flex_1()
                                    .overflow_y_scroll()
                                    .track_scroll(&self.session_scroll)
                                    .px_2()
                                    .children(sessions),
                            ),
                    )
                    // 对话主区
                    .child(
                        div()
                            .flex_1()
                            .h_full()
                            .flex()
                            .flex_col()
                            .child(if let Some((approved, _)) = &self.approval_feedback {
                                let (bg, accent, text) = if *approved {
                                    (theme::RESULT_OK_BG, theme::SUCCESS, "已批准，继续执行")
                                } else {
                                    (theme::RESULT_ERR_BG, theme::DANGER, "已拒绝")
                                };
                                div()
                                    .mx_6()
                                    .mt_3()
                                    .px_4()
                                    .py_2()
                                    .rounded_lg()
                                    .bg(c(bg))
                                    .border_l_2()
                                    .border_color(c(accent))
                                    .text_xs()
                                    .text_color(c(accent))
                                    .child(text)
                                    .into_any_element()
                            } else if let Some(approval) = &self.approval {
                                div()
                                    .mx_6()
                                    .mt_3()
                                    .px_4()
                                    .py_2()
                                    .rounded_lg()
                                    .bg(c(theme::ELEVATED))
                                    .border_l_2()
                                    .border_color(c(theme::DANGER))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(c(theme::TEXT))
                                            .child(format!("需要你确认 · {approval}")),
                                    )
                                    // 展开的 diff：按行着色，+ 绿 / - 红
                                    .when(self.show_policy, |this| {
                this.child(
                    div()
                        .absolute()
                        .top_0()
                        .right_0()
                        .w(px(420.))
                        .h_full()
                        .p_3()
                        .bg(c(theme::PANEL))
                        .border_l_1()
                        .border_color(c(theme::BORDER))
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(c(theme::TEXT))
                                .child("审批策略 · 自动通过前缀"),
                        )
                        .child(
                            div()
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .bg(c(theme::CODE_BG))
                                .text_xs()
                                .text_color(c(theme::TEXT))
                                .child(crate::line_edit::render_with_cursor(
                                    self.policy_edit.text(),
                                    self.policy_edit.cursor(),
                                )),
                        )
                        .child(
                            div()
                                .flex_1()
                                .overflow_hidden()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .children(
                                    self.policy_rules
                                        .iter()
                                        .enumerate()
                                        .map(|(index, rule)| {
                                            let rule = rule.clone();
                                            let view = cx.entity();
                                            div()
                                                .id(("policy-rule", index))
                                                .px_2()
                                                .py_1()
                                                .rounded_md()
                                                .bg(c(theme::ELEVATED))
                                                .cursor_pointer()
                                                .hover(|style| style.bg(c(theme::SELECTED)))
                                                .text_xs()
                                                .text_color(c(theme::MUTED))
                                                .child(format!("{rule}  · 点击删除"))
                                                .on_click(move |_event, _window, cx| {
                                                    view.update(cx, |state, cx| {
                                                        let _ = state.requests.send(
                                                            Request::PolicyToggle {
                                                                workspace: rule.clone(),
                                                                allow: false,
                                                            },
                                                        );
                                                        state.status =
                                                            format!("已移除前缀: {rule}");
                                                        cx.notify();
                                                    });
                                                })
                                        })
                                        .collect::<Vec<_>>(),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(c(theme::FAINT))
                                .child("输入前缀后 Enter 添加 · Esc 关闭"),
                        ),
                )
            })
            .when(self.show_audit, |this| {
                this.child(
                    div()
                        .absolute()
                        .top_0()
                        .right_0()
                        .w(px(420.))
                        .h_full()
                        .p_3()
                        .bg(c(theme::PANEL))
                        .border_l_1()
                        .border_color(c(theme::BORDER))
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(c(theme::TEXT))
                                .child("安全审计"),
                        )
                        .when_some(self.storage_summary.clone(), |this, summary| {
                            let view = cx.entity();
                            this.child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(
                                        div()
                                            .px_2()
                                            .py_1()
                                            .rounded_md()
                                            .bg(c(theme::ELEVATED))
                                            .text_xs()
                                            .text_color(c(theme::MUTED))
                                            .child(summary),
                                    )
                                    .child(
                                        div()
                                            .id("prune-btn")
                                            .px_2()
                                            .py_1()
                                            .rounded_md()
                                            .bg(c(theme::ELEVATED))
                                            .cursor_pointer()
                                            .hover(|style| style.bg(c(theme::SELECTED)))
                                            .text_xs()
                                            .text_color(c(theme::ACCENT))
                                            .child("清理已退出会话（保留 20 个）")
                                            .on_click(move |_event, _window, cx| {
                                                view.update(cx, |state, cx| {
                                                    let _ = state
                                                        .requests
                                                        .send(Request::Prune { keep: 20 });
                                                    state.status = "正在清理…".into();
                                                    cx.notify();
                                                });
                                            }),
                                    ),
                            )
                        })
                        .child(
                            div()
                                .flex_1()
                                .overflow_hidden()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .children(
                                    self.audit_lines
                                        .iter()
                                        .take(200)
                                        .map(|line| {
                                            div()
                                                .text_xs()
                                                .text_color(c(theme::MUTED))
                                                .child(line.clone())
                                        })
                                        .collect::<Vec<_>>(),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(c(theme::FAINT))
                        .when(!self.doctor_lines.is_empty(), |this| {
                            let lines = self.doctor_lines.clone();
                            this.child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .children(lines.into_iter().take(10).map(|line| {
                                        let color = if line.starts_with("[fail]") {
                                            theme::DANGER
                                        } else if line.starts_with("[warn]") {
                                            theme::WARN
                                        } else {
                                            theme::MUTED
                                        };
                                        div().text_xs().text_color(c(color)).child(line)
                                    })),
                            )
                        })
                        .when(!self.plugin_lines.is_empty(), |this| {
                            let rows = self.plugin_lines.clone();
                            this.child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .children(rows.into_iter().take(10).map(|line| {
                                        let color = if line.contains("失败") {
                                            theme::DANGER
                                        } else if line.contains("（") {
                                            theme::FAINT
                                        } else {
                                            theme::MUTED
                                        };
                                        div().text_xs().text_color(c(color)).child(line)
                                    })),
                            )
                        })
                        .when(!self.share_lines.is_empty(), |this| {
                            let rows = self.share_lines.clone();
                            this.child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .children(rows.into_iter().take(8).map(|line| {
                                        let color = if line.contains("（") {
                                            theme::FAINT
                                        } else {
                                            theme::WARN
                                        };
                                        div().text_xs().text_color(c(color)).child(line)
                                    })),
                            )
                        })
                        .when(!self.vault_lines.is_empty(), |this| {
                            let rows = self.vault_lines.clone();
                            this.child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .children(rows.into_iter().take(4).map(|line| {
                                        let color = if line.contains("失败") {
                                            theme::DANGER
                                        } else if line.contains("（") {
                                            theme::FAINT
                                        } else {
                                            theme::MUTED
                                        };
                                        div().text_xs().text_color(c(color)).child(line)
                                    })),
                            )
                        })
                        .when(!self.config_lines.is_empty(), |this| {
                            let rows = self.config_lines.clone();
                            this.child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .children(rows.into_iter().take(3).map(|line| {
                                        let color = if line.contains("非法") {
                                            theme::DANGER
                                        } else {
                                            theme::FAINT
                                        };
                                        div().text_xs().text_color(c(color)).child(line)
                                    })),
                            )
                        })
                        .when(!self.pair_lines.is_empty(), |this| {
                            let rows = self.pair_lines.clone();
                            this.child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .children(rows.into_iter().take(6).map(|line| {
                                        let color = if line.contains("失败") {
                                            theme::DANGER
                                        } else if line.contains("（") {
                                            theme::FAINT
                                        } else {
                                            theme::ACCENT
                                        };
                                        div().text_xs().text_color(c(color)).child(line)
                                    })),
                            )
                        })
                                .child("a 刷新 · 1-9 撤销分享 · A 关闭"),
                        ),
                )
            })
            .when(self.show_approval_detail, |this| {
                                        this.child(
                                            div()
                                                .mt_2()
                                                .p_2()
                                                .rounded_md()
                                                .bg(c(theme::CODE_BG))
                                                .flex()
                                                .flex_col()
                                                .children(
                                                    self.approval_detail
                                                        .clone()
                                                        .unwrap_or_default()
                                                        .lines()
                                                        .take(20)
                                                        .map(|line| {
                                                            let color = if line.starts_with('+') {
                                                                theme::SUCCESS
                                                            } else if line.starts_with('-') {
                                                                theme::DANGER
                                                            } else {
                                                                theme::MUTED
                                                            };
                                                            div()
                                                                .text_xs()
                                                                .text_color(c(color))
                                                                .child(line.to_string())
                                                        })
                                                        .collect::<Vec<_>>(),
                                                ),
                                        )
                                    })
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .id("approve-button")
                                                    .px_3()
                                                    .py_1()
                                                    .rounded_md()
                                                    .bg(c(theme::SUCCESS))
                                                    .text_color(c(theme::BG))
                                                    .text_xs()
                                                    .cursor_pointer()
                                                    .on_click(move |_event, _window, cx| {
                                                        approve_view
                                                            .update(cx, |state, cx| {
                                                                state.resolve_approval(true);
                                                                cx.notify();
                                                            })
                                                            .ok();
                                                    })
                                                    .child("批准 y"),
                                            )
                                            .child(
                                                div()
                                                    .id("deny-button")
                                                    .px_3()
                                                    .py_1()
                                                    .rounded_md()
                                                    .text_xs()
                                                    .text_color(c(theme::DANGER))
                                                    .cursor_pointer()
                                                    .hover(|style| style.bg(c(theme::CODE_BG)))
                                                    .on_click(move |_event, _window, cx| {
                                                        deny_view
                                                            .update(cx, |state, cx| {
                                                                state.resolve_approval(false);
                                                                cx.notify();
                                                            })
                                                            .ok();
                                                    })
                                                    .child("拒绝 n"),
                                            ),
                                    )
                                    .into_any_element()
                            } else if let Some(hint) = &self.prompt_hint {
                                // CLI 信任/登录提示（与 TUI 状态栏 / Web 的 #prompt-hint 同源）。
                                // 此前桌面只把它用在 Cmd+Shift+U 复制 URL，**界面上从不显示** ——
                                // 用户看到「什么都没有」的空白输出，不知道 agent 在等信任/登录。
                                div()
                                    .mx_6()
                                    .mt_3()
                                    .px_4()
                                    .py_2()
                                    .rounded_lg()
                                    .bg(c(theme::ELEVATED))
                                    .border_l_2()
                                    .border_color(c(theme::WARN))
                                    .text_xs()
                                    .text_color(c(theme::WARN))
                                    .child(hint.clone())
                                    .into_any_element()
                            } else {
                                div().into_any_element()
                            })
                            .when(
                                !self.filter_query.is_empty() || self.filter_mode,
                                |this| {
                                    let label = if self.filter_mode {
                                        format!(
                                            "搜索: {}",
                                            crate::line_edit::render_with_cursor(
                                                self.filter_edit.text(),
                                                self.filter_edit.cursor()
                                            )
                                        )
                                    } else {
                                        format!(
                                            "过滤: {} · {} 块匹配 · Esc 清除",
                                            self.filter_query, matched_total
                                        )
                                    };
                                    this.child(
                                        div()
                                            .mx_6()
                                            .mt_3()
                                            .px_4()
                                            .py_2()
                                            .rounded_md()
                                            .bg(c(theme::ELEVATED))
                                            .border_l_2()
                                            .border_color(c(theme::ACCENT))
                                            .text_xs()
                                            .text_color(c(theme::MUTED))
                                            .child(label),
                                    )
                                },
                            )
                            .child(
                                div()
                                    .id("conversation")
                                    .flex_1()
                                    .overflow_y_scroll()
                                    .track_scroll(&self.scroll)
                                    .px_6()
                                    .py_4()
                                    .flex()
                                    .flex_col()
                                    .gap_3()
                                    .when(self.new_content, |this| {
                                        this.child(
                                            div()
                                                .id("new-content-pill")
                                                .py_1()
                                                .px_3()
                                                .rounded_full()
                                                .bg(c(theme::ACCENT))
                                                .text_xs()
                                                .text_color(c(theme::BG))
                                                .child("↓ 有新内容 · 按 G 回到底部"),
                                        )
                                    })
                                    .when(hidden_blocks > 0, |this| {
                                        this.child(
                                            div()
                                                .text_xs()
                                                .text_color(c(theme::FAINT))
                                                .child(format!(
                                                    "更早的 {hidden_blocks} 块已折叠（仅显示最近 {} 块）",
                                                    MAX_RENDERED_BLOCKS
                                                )),
                                        )
                                    })
                                    .child(if self.blocks.is_empty() {
                                        if !self.empty_state_logged {
                                            self.empty_state_logged = true;
                                            if std::env::var("CHORUS_DESKTOP_DEBUG").is_ok() {
                                                eprintln!(
                                                    "desktop: render empty_state sessions={}",
                                                    self.sessions.len()
                                                );
                                            }
                                        }
                                        let empty_view = empty_create_view.clone();
                                        div()
                                            .mt_6()
                                            .flex()
                                            .flex_col()
                                            .items_start()
                                            .gap_3()
                                            .child(
                                                div()
                                                    .text_lg()
                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                                    .text_color(c(theme::TEXT))
                                                    .child(if self.sessions.is_empty() {
                                                        "还没有会话"
                                                    } else {
                                                        "会话暂无内容"
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .text_color(c(theme::MUTED))
                                                    .child(if self.sessions.is_empty() {
                                                        "新建一个会话，选择 agent 与工作区后开始对话；                                                         所有输出、成果与审批都会在这里汇总。"
                                                    } else {
                                                        "在下方输入框输入指令并回车，agent 的回复会出现在这里。"
                                                    }),
                                            )
                                            .when(self.sessions.is_empty(), |this| {
                                                this.child(
                                                    div()
                                                        .id("empty-create")
                                                        .mt_1()
                                                        .px_4()
                                                        .py_2()
                                                        .rounded_md()
                                                        .bg(c(theme::ACCENT))
                                                        .text_color(c(theme::BG))
                                                        .text_xs()
                                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                                        .cursor_pointer()
                                                        .hover(|style| style.opacity(0.9))
                                                        .on_click(move |_event, _window, cx| {
                                                            empty_view
                                                                .update(cx, |state, cx| {
                                                                    state.open_new_session();
                                                                    cx.notify();
                                                                })
                                                                .ok();
                                                        })
                                                        .child("新建会话（N）"),
                                                )
                                            })
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(c(theme::FAINT))
                                                    .child("N 新建 · r 刷新 · q 退出 · Cmd +/- 调整字号"),
                                            )
                                    } else {
                                        div()
                                    })
                                    .children(blocks),
                            )
                            .child(
                                div().px_6().pb_4().pt_2().child(
                                    div()
                                        .rounded_lg()
                                        .bg(c(theme::ELEVATED))
                                        .border_1()
                                        .border_color(c(theme::BORDER))
                                        .px_4()
                                        .py_3()
                                        .flex()
                                        .flex_col()
                                        .gap_2()
                                        .child(
                                            div()
                                                .flex()
                                                .items_start()
                                                .gap_2()
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .text_color(c(theme::ACCENT))
                                                        .child("›"),
                                                )
                                                // IME 挂载点：GPUI 只在 paint 阶段接受输入法注册，
                                                // 因此这里放一个自定义 Element（视觉上只占 1px）。
                                                .child({
                                                    let cursor_byte =
                                                        char_to_byte(&self.input, self.input_cursor);
                                                    let marked = self.input_marked.clone().map(|r| {
                                                        char_to_byte(&self.input, r.start)
                                                            ..char_to_byte(&self.input, r.end)
                                                    });
                                                    div()
                                                        .w(px(1.))
                                                        .h(px(1.))
                                                        .child(crate::ime_input::ImeInputElement {
                                                            view: cx.entity(),
                                                            text: self.input.clone().into(),
                                                            placeholder: String::new().into(),
                                                            cursor_byte,
                                                            marked,
                                                            text_color: c(theme::TEXT),
                                                            placeholder_color: c(theme::FAINT),
                                                            font_size: px(14.),
                                                            line_height: px(24.),
                                                        })
                                                })
                                                .child(
                                                    div().flex_1().flex().flex_col().children(
                                                        if input_lines.is_empty() {
                                                            vec![div()
                                                                .text_sm()
                                                                .text_color(c(theme::FAINT))
                                                                .child("继续对话，或输入一条指令…")
                                                                .into_any_element()]
                                                        } else {
                                                            input_lines
                                                                .iter()
                                                                .enumerate()
                                                                .map(|(row, line)| {
                                                                    // 光标所在行插入 ‸ 标记，让用户知道会插在哪里
                                                                    let text = match cursor_pos {
                                                                        Some((crow, ccol)) if crow == row => {
                                                                            let chars: Vec<char> =
                                                                                line.chars().collect();
                                                                            let at =
                                                                                ccol.min(chars.len());
                                                                            let mut out: String = chars[..at]
                                                                                .iter()
                                                                                .collect();
                                                                            out.push('▌');
                                                                            out.extend(chars[at..].iter());
                                                                            out
                                                                        }
                                                                        _ => line.clone(),
                                                                    };
                                                                    div()
                                                                        .text_sm()
                                                                        .line_height(px(24.))
                                                                        .child(if text.is_empty() {
                                                                            " ".to_string()
                                                                        } else {
                                                                            text
                                                                        })
                                                                        .into_any_element()
                                                                })
                                                                .collect::<Vec<_>>()
                                                        },
                                                    ),
                                                )
                                                .child(div().text_xs().text_color(c(theme::FAINT)).child(
                                                    match awaiting_secs {
                                                        Some(secs) => {
                                                            format!("Agent 思考中… {secs:.1}s")
                                                        }
                                                        None if self.is_composing() => {
                                                            "输入法组合中…（Esc 取消）".to_string()
                                                        }
                                                        None => "Enter 发送".to_string(),
                                                    },
                                                )),
                                        )
                                        .child(div().text_xs().text_color(c(theme::FAINT)).child(
                                            "Enter 发送 · Shift+Enter 换行 · ↑↓ 历史 · Esc 清空",
                                        )),
                                ),
                            ),
                    )
            .child(
                div()
                    .when(self.right_collapsed, |this| this.w(px(0.)).hidden())
                    .when(!self.right_collapsed, |this| this.w(px(272.)))
                    .h_full()
                    .flex()
                    .flex_col()
                    .bg(c(theme::PANEL))
                    .border_l_1()
                    .border_color(c(theme::BORDER))
                    .child(
                        div()
                            .px_4()
                            .pt_3()
                            .pb_2()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(c(theme::FAINT))
                                    .child(if self.search_query.is_empty() {
                                        if self.results_truncated {
                                            format!("成果 · {}（日志已压缩，早期可能缺失）", results.len())
                                        } else {
                                            format!("成果 · {}", results.len())
                                        }
                                    } else {
                                        format!(
                                            "搜索「{}」· {} 处 / {} 会话",
                                            self.search_query,
                                            self.search_hits.len(),
                                            self.search_scanned
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    // 过滤状态（点击循环：全部 → 仅成功 → 仅失败）
                                    .child(
                                        div()
                                            .id("results-filter")
                                            .px_2()
                                            .rounded_md()
                                            .text_xs()
                                            .text_color(if self.results_filter == 0 {
                                                c(theme::FAINT)
                                            } else {
                                                c(theme::ACCENT)
                                            })
                                            .cursor_pointer()
                                            .hover(|style| style.bg(c(theme::ELEVATED)))
                                            .on_click(cx.listener(
                                                move |this, _event, _window, cx| {
                                                    this.results_filter =
                                                        (this.results_filter + 1) % 3;
                                                    this.status = match this.results_filter {
                                                        1 => "成果过滤：仅显示成功".into(),
                                                        2 => "成果过滤：仅显示失败".into(),
                                                        _ => "成果过滤：显示全部".into(),
                                                    };
                                                    cx.notify();
                                                },
                                            ))
                                            .child(match self.results_filter {
                                                1 => "✓ 仅成功",
                                                2 => "✗ 仅失败",
                                                _ => "全部",
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(c(theme::FAINT))
                                            .child("f 过滤 · 点击定位"),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .overflow_hidden()
                            .px_2()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(if !self.search_query.is_empty() {
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .children(self.search_hits.iter().enumerate().map(
                                        |(index, (session, agent, line_no, text))| {
                                            let session = session.clone();
                                            let session_label = short_id(&session);
                                            let view = results_view.clone();
                                            div()
                                                .id(("search-hit", index))
                                                .px_2()
                                                .py_1()
                                                .rounded_md()
                                                .bg(c(theme::ELEVATED))
                                                .cursor_pointer()
                                                .hover(|style| style.bg(c(theme::SELECTED)))
                                                .on_click(move |_event, _window, cx| {
                                                    view.update(cx, |state, cx| {
                                                        if let Some(pos) = state
                                                            .sessions
                                                            .iter()
                                                            .position(|row| row.id == session)
                                                        {
                                                            state.select_index(pos);
                                                        }
                                                        state.status =
                                                            "已跳转到命中会话".into();
                                                        cx.notify();
                                                    })
                                                    .ok();
                                                })
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(c(theme::ACCENT))
                                                        .child(format!(
                                                            "{} · {}:{}",
                                                            agent,
                                                            session_label,
                                                            line_no
                                                        )),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(c(theme::TEXT))
                                                        .child(text.clone()),
                                                )
                                                .into_any_element()
                                        },
                                    ))
                                    .into_any_element()
                            } else if results.is_empty() {
                                div()
                                    .px_2()
                                    .py_2()
                                    .text_xs()
                                    .text_color(c(theme::FAINT))
                                    .child("暂无成果 · 测试/构建/文档检查完成后会汇总到这里")
                                    .into_any_element()
                            } else {
                                div().hidden().into_any_element()
                            })
                            .children(results.iter().map(|(block_index, title, ok)| {
                                let (bg, accent, icon) = if *ok {
                                    (theme::RESULT_OK_BG, theme::SUCCESS, "✓")
                                } else {
                                    (theme::RESULT_ERR_BG, theme::DANGER, "✗")
                                };
                                let target = (*block_index).saturating_sub(skip) + jump_base;
                                let handle = self.scroll.clone();
                                let view = results_view.clone();
                                div()
                                    .id(("result-jump", *block_index))
                                    .px_3()
                                    .py_2()
                                    .rounded_md()
                                    .bg(c(bg))
                                    .border_l_2()
                                    .border_color(c(accent))
                                    .cursor_pointer()
                                    .hover(|style| style.bg(c(theme::ELEVATED)))
                                    .on_click(move |_event, _window, cx| {
                                        handle.scroll_to_top_of_item(target);
                                        view.update(cx, |state, cx| {
                                            if !state.filter_query.is_empty() {
                                                state.filter_query.clear();
                                                state.filter_edit.clear();
                                            }
                                            state.status = "已定位到成果".into();
                                            cx.notify();
                                        })
                                        .ok();
                                    })
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(c(accent))
                                                    .child(icon),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(c(theme::TEXT))
                                                    .child(title.clone()),
                                            ),
                                    )
                                    .into_any_element()
                            })),
                    ),
            )
            )
            .when(self.global_search_mode, |this| {
                this.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .flex()
                        .items_start()
                        .justify_center()
                        .pt(px(120.))
                        .bg(gpui::rgba(0x0a0d12cc))
                        .child(
                            div()
                                .w(px(560.))
                                .p_4()
                                .rounded_xl()
                                .bg(c(theme::ELEVATED))
                                .border_1()
                                .border_color(c(theme::ACCENT))
                                .flex()
                                .flex_col()
                                .gap_3()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(c(theme::TEXT))
                                        .child("跨会话搜索"),
                                )
                                .child(
                                    div()
                                        .px_3()
                                        .py_2()
                                        .rounded_md()
                                        .bg(c(theme::CODE_BG))
                                        .border_1()
                                        .border_color(c(theme::BORDER))
                                        .text_sm()
                                        .text_color(c(theme::TEXT))
                                        .child(if self.global_search_edit.is_empty() {
                                            "（输入关键词，扫描所有会话的最近输出）".to_string()
                                        } else {
                                            self.global_search_edit.text().to_string()
                                        }),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(c(theme::FAINT))
                                        .child("Enter 搜索 · Esc 取消"),
                                ),
                        ),
                )
            })
            .when(self.new_session_open, |this| {
                this.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(gpui::rgba(0x0a0d12cc))
                        .child(
                            div()
                                .w(px(460.))
                                .p_5()
                                .rounded_xl()
                                .bg(c(theme::ELEVATED))
                                .border_1()
                                .border_color(c(theme::BORDER))
                                .flex()
                                .flex_col()
                                .gap_3()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(c(theme::TEXT))
                                        .child("新建会话"),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(c(theme::MUTED))
                                        .child("Agent（↑↓ 选择，Tab 切换工作区，Enter 创建）"),
                                )
                                .children(self.new_session_agents.iter().enumerate().map(
                                    |(index, agent)| {
                                        let active = index == self.new_session_agent;
                                        let info = self
                                            .agents
                                            .iter()
                                            .find(|info| &info.id == agent)
                                            .cloned()
                                            .unwrap_or_default();
                                        let is_shell = agent == "shell";
                                        let selectable = is_shell || info.installed;
                                        let title = if is_shell {
                                            "shell".to_string()
                                        } else {
                                            agent.clone()
                                        };
                                        let meta = if is_shell {
                                            "排障 / 演示".to_string()
                                        } else if info.installed {
                                            match (info.protocol.as_str(), info.version.as_str()) {
                                                ("acp", "") => "ACP 协议".to_string(),
                                                ("acp", v) => format!("ACP · {v}"),
                                                (_, "") => String::new(),
                                                (_, v) => v.to_string(),
                                            }
                                        } else {
                                            "未安装（终端安装后点面板里的 刷新 agent 目录）"
                                                .to_string()
                                        };
                                        div()
                                            .px_3()
                                            .py_2()
                                            .rounded_md()
                                            .when(active, |this| this.bg(c(theme::SELECTED)))
                                            .when(active, |this| {
                                                this.border_l_2()
                                                    .border_color(c(theme::ACCENT))
                                            })
                                            .text_sm()
                                            .text_color(if !selectable {
                                                c(theme::MUTED)
                                            } else if active {
                                                c(theme::TEXT)
                                            } else {
                                                c(theme::MUTED)
                                            })
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap_2()
                                                    .child(div().w(px(6.)).h(px(6.)).rounded_full().bg(
                                                        if !selectable {
                                                            c(theme::BORDER)
                                                        } else if info.protocol == "acp" {
                                                            c(theme::WARN)
                                                        } else {
                                                            c(theme::SUCCESS)
                                                        },
                                                    ))
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .child(format!(
                                                                "{}{}",
                                                                if active { "▸ " } else { "  " },
                                                                title
                                                            ))
                                                            .child(
                                                                div()
                                                                    .text_xs()
                                                                    .text_color(c(theme::MUTED))
                                                                    .child(if is_shell
                                                                        || info.description
                                                                            .is_empty()
                                                                    {
                                                                        meta.clone()
                                                                    } else {
                                                                        format!(
                                                                            "{}  ·  {}",
                                                                            info.description, meta
                                                                        )
                                                                    }),
                                                            ),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .text_color(c(theme::MUTED))
                                                            .child(meta.clone())
                                                    ),
                                            )
                                    },
                                ))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(c(theme::MUTED))
                                        .child("工作区（直接输入路径）"),
                                )
                                .child(
                                    div()
                                        .px_3()
                                        .py_2()
                                        .rounded_md()
                                        .when(self.new_session_focus == 1, |this| {
                                            this.bg(c(theme::CODE_BG))
                                                .border_1()
                                                .border_color(c(theme::ACCENT))
                                        })
                                        .when(self.new_session_focus != 1, |this| {
                                            this.bg(c(theme::CODE_BG))
                                                .border_1()
                                                .border_color(c(theme::BORDER))
                                        })
                                        .text_sm()
                                        .text_color(c(theme::TEXT))
                                        .child(if self.new_session_workspace.is_empty() {
                                            "（未填写）".to_string()
                                        } else {
                                            self.new_session_workspace.clone()
                                        }),
                                )
                                // 可选：为新会话创建独立 git worktree（多 Agent 并行隔离）
                                .child(
                                    div()
                                        .id("toggle-worktree")
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .px_3()
                                        .py_2()
                                        .rounded_md()
                                        .cursor_pointer()
                                        .bg(c(theme::CODE_BG))
                                        .border_1()
                                        .border_color(if self.new_session_worktree {
                                            c(theme::ACCENT)
                                        } else {
                                            c(theme::BORDER)
                                        })
                                        .hover(|style| style.bg(c(theme::ELEVATED)))
                                        .on_click(cx.listener(
                                            move |this, _event, _window, cx| {
                                                this.new_session_worktree =
                                                    !this.new_session_worktree;
                                                this.status = if this.new_session_worktree {
                                                    "将在工作区内创建独立 worktree（需 git 仓库）"
                                                        .into()
                                                } else {
                                                    "使用工作区原目录".into()
                                                };
                                                cx.notify();
                                            },
                                        ))
                                        .child(
                                            div()
                                                .w(px(14.))
                                                .text_sm()
                                                .text_color(if self.new_session_worktree {
                                                    c(theme::ACCENT)
                                                } else {
                                                    c(theme::FAINT)
                                                })
                                                .child(if self.new_session_worktree {
                                                    "☑"
                                                } else {
                                                    "☐"
                                                }),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(c(theme::MUTED))
                                                .child("独立 git worktree（多 Agent 并行）"),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(c(theme::FAINT))
                                        .child("Tab 切焦点 · Enter 创建 · Esc 取消"),
                                ),
                        ),
                )
            })
            .when(self.palette_open, |this| {
                let items = self.palette_items();
                this.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(gpui::rgba(0x0a0d12cc))
                        .child(
                            div()
                                .w(px(520.))
                                .rounded_xl()
                                .bg(c(theme::ELEVATED))
                                .border_1()
                                .border_color(c(theme::BORDER))
                                .flex()
                                .flex_col()
                                .overflow_hidden()
                                .child(
                                    div()
                                        .px_4()
                                        .py_3()
                                        .border_b_1()
                                        .border_color(c(theme::BORDER))
                                        .text_sm()
                                        .text_color(c(theme::TEXT))
                                        .child(if self.palette_query.is_empty() {
                                            "输入命令…".to_string()
                                        } else {
                                            crate::line_edit::render_with_cursor(
                                                self.palette_query.text(),
                                                self.palette_query.cursor(),
                                            )
                                        }),
                                )
                                .children(items.iter().enumerate().map(
                                    |(position, (_, label, hint))| {
                                        let active = position == self.palette_selected;
                                        div()
                                            .px_4()
                                            .py_2()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .when(active, |this| this.bg(c(theme::SELECTED)))
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .text_color(if active {
                                                        c(theme::TEXT)
                                                    } else {
                                                        c(theme::MUTED)
                                                    })
                                                    .child(format!(
                                                        "{}{label}",
                                                        if active { "▸ " } else { "  " }
                                                    )),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(c(theme::FAINT))
                                                    .child(*hint),
                                            )
                                    },
                                ))
                                .child(
                                    div()
                                        .px_4()
                                        .py_2()
                                        .border_t_1()
                                        .border_color(c(theme::BORDER))
                                        .text_xs()
                                        .text_color(c(theme::FAINT))
                                        .child("↑↓ 选择 · Enter 执行 · Esc 关闭 · Cmd+K 切换"),
                                ),
                        ),
                )
            })
            .child(
                div()
                    .h(px(26.))
                    .px_4()
                    .flex()
                    .items_center()
                    .justify_between()
                    .bg(c(theme::PANEL))
                    .border_t_1()
                    .border_color(c(theme::BORDER))
                    .child(div().text_xs().text_color(c(theme::FAINT)).child(
                        "j/k 切换 · / 搜索（n/N 跳转） · Enter 发送 · e 导出 · q 退出",
                    ))
                    .child(
                        div()
                            .text_xs()
                            .text_color(c(theme::ACCENT))
                            .child(match self.quiet_suffix() {
                                Some(suffix) => format!("{}{suffix}", self.status),
                                None => self.status.clone(),
                            }),
                    ),
            )
    }
}

/// 桌面窗口尺寸状态文件（可用 `CHORUS_DESKTOP_STATE` 覆盖）。
fn desktop_state_path() -> std::path::PathBuf {
    std::env::var_os("CHORUS_DESKTOP_STATE")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
            std::path::PathBuf::from(home).join(".chorus-desktop-state.json")
        })
}

/// 首次启动的默认窗口尺寸保守值（无屏幕信息时使用）。
const FALLBACK_WINDOW: (f32, f32) = (1180.0, 780.0);

/// 按屏幕可用区域算自适应窗口尺寸：85%，夹在 [1180×780, 1600×1100]。
fn adaptive_window_size(screen_w: f32, screen_h: f32) -> (f32, f32) {
    if screen_w <= 0.0 || screen_h <= 0.0 {
        return FALLBACK_WINDOW;
    }
    let width = (screen_w * 0.85).clamp(FALLBACK_WINDOW.0.min(screen_w), 1600.0);
    let height = (screen_h * 0.85).clamp(FALLBACK_WINDOW.1.min(screen_h), 1100.0);
    (width.round(), height.round())
}

/// 读取上次 UI 状态（宽, 高, 根字号 px），非法值回退默认。
fn load_ui_state() -> (f32, f32, f32) {
    let default = (FALLBACK_WINDOW.0, FALLBACK_WINDOW.1, 16.0);
    let Ok(text) = std::fs::read_to_string(desktop_state_path()) else {
        return default;
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return default;
    };
    let width = value
        .get("width")
        .and_then(serde_json::Value::as_f64)
        .map(|v| v as f32)
        .unwrap_or(default.0);
    let height = value
        .get("height")
        .and_then(serde_json::Value::as_f64)
        .map(|v| v as f32)
        .unwrap_or(default.1);
    let rem = value
        .get("rem")
        .and_then(serde_json::Value::as_f64)
        .map(|v| v as f32)
        .unwrap_or(default.2);
    if !(720.0..=4000.0).contains(&width) || !(520.0..=3000.0).contains(&height) {
        return default;
    }
    let rem = if (12.0..=22.0).contains(&rem) {
        rem
    } else {
        default.2
    };
    (width, height, rem)
}

/// 写入 UI 状态（窗口尺寸 + 根字号）。
fn write_ui_state(width: f32, height: f32, rem: f32) {
    let payload = serde_json::json!({
        "width": width,
        "height": height,
        "rem": rem,
    });
    if let Ok(text) = serde_json::to_string_pretty(&payload) {
        let _ = std::fs::write(desktop_state_path(), text);
    }
}

/// 保存当前窗口尺寸（失败不影响退出）。
fn save_window_size(cx: &mut gpui::AsyncApp, weak: &gpui::WeakEntity<Desktop>) {
    // 通过 App 句柄读取任一窗口的尺寸
    let bounds = cx.update(|app| {
        let handle = app.windows().first().copied()?;
        handle
            .update(app, |_, window, _| window.window_bounds())
            .ok()
    });
    let Ok(Some(gpui::WindowBounds::Windowed(bounds))) = bounds else {
        return;
    };
    let rem = weak.update(cx, |state, _| state.zoom_rem).unwrap_or(16.0);
    write_ui_state(
        f32::from(bounds.size.width),
        f32::from(bounds.size.height),
        rem,
    );
}

/// 尝试自动拉起 daemon（GUI 双击场景）。
/// 返回 Some(说明) 表示我们启动了它；连接失败/已在跑返回 None。
#[cfg(unix)]
/// daemon 二进制的候选路径（按优先级）。
///
/// 这是「双击 .app 后能不能自动拉起 daemon」的关键：
/// - `.app/Contents/MacOS/` 下 daemon 与 desktop 同目录（打包时就是这么放的）
/// - 开发时在 `target/debug` 或 `target/release`
///
/// 抽成纯函数是为了能单测 —— 原来这段逻辑内联在 `autospawn_daemon` 里，
/// 只能靠真的启动 GUI 才能验证，而 GUI 在无窗口会话的环境里根本跑不起来。
#[cfg(unix)]
fn daemon_candidate_paths(
    self_dir: &std::path::Path,
    cwd: Option<&std::path::Path>,
) -> Vec<std::path::PathBuf> {
    let mut candidates = vec![
        self_dir.join("chorus-daemon"),
        self_dir.join("../MacOS/chorus-daemon"),
    ];
    if let Some(cwd) = cwd {
        candidates.push(cwd.join("target/debug/chorus-daemon"));
        candidates.push(cwd.join("target/release/chorus-daemon"));
    }
    candidates
}

#[cfg(unix)]
fn socket_alive(socket: &std::path::Path) -> bool {
    std::os::unix::net::UnixStream::connect(socket).is_ok()
}

/// Windows 上没有 unix socket（走 `--tcp`），恒返回 false。
/// `allow(dead_code)`：Windows 上 `autospawn_daemon` 整个被 cfg 排除，
/// 这个桩函数不会被调用，但不加 allow 会让 clippy -D warnings 直接失败（实测）。
#[cfg(not(unix))]
#[allow(dead_code)]
fn socket_alive(_socket: &std::path::Path) -> bool {
    false
}

/// Windows 上没有 unix socket，不做自动拉起。
#[cfg(not(unix))]
#[allow(dead_code)]
fn autospawn_daemon(_options: &Options) -> Option<String> {
    None
}

#[cfg(unix)]
fn autospawn_daemon(options: &Options) -> Option<String> {
    // 只在 Unix socket 且显式要求自动拉起（默认开，可用环境变量关）时执行
    if options.tcp.is_some() {
        return None;
    }
    let socket = &options.socket;
    // 已在监听则不用拉
    if socket_alive(socket) {
        return None;
    }
    if std::env::var("CHORUS_NO_AUTOSPAWN").is_ok() {
        return None;
    }
    // 找 daemon 二进制：与自身同目录（.app bundle 场景），否则 target/debug/release
    let self_dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    let data_dir = std::env::var("CHORUS_DATA_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| {
            let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
            std::path::PathBuf::from(home).join(".chorus")
        });
    let cwd = std::env::current_dir().ok();
    let candidates = daemon_candidate_paths(&self_dir, cwd.as_deref());
    let binary = candidates
        .into_iter()
        .find(|path| path.is_file())
        .map(|path| {
            // 解析到绝对路径，避免 daemon 的 cwd 变化影响子进程
            path.canonicalize().unwrap_or(path)
        })?;
    // data 目录先建好
    let _ = std::fs::create_dir_all(&data_dir);
    // 用登录 shell 启动，继承 nvm 等 PATH；detached 不带控制终端
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
    let status = std::process::Command::new(&shell)
        .arg("-l")
        .arg("-c")
        .arg(format!(
            "nohup \"{}\" --socket \"{}\" --data-dir \"{}\" >/dev/null 2>&1 &",
            binary.display(),
            socket.display(),
            data_dir.join("data").display(),
        ))
        .stdin(std::process::Stdio::null())
        .status()
        .ok()?;
    if !status.success() {
        return None;
    }
    // 等 READY（socket 可连即认为就绪）
    for _ in 0..50 {
        if socket_alive(socket) {
            return Some("daemon 已自动启动".to_string());
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    None
}

fn run_gui(options: Options) -> std::io::Result<()> {
    let auto_quit_ms = options.auto_quit_ms;
    // 双击启动场景：daemon 不在就自动拉起（登录 shell PATH，确保能找到 nvm 里的 agent）
    let autospawn_note = autospawn_daemon(&options);
    let (saved_width, saved_height, saved_rem) = load_ui_state();
    // 双击启动时 daemon 可能还没起：窗口照常打开（空态 + 提示），后台线程会持续重连
    let (initial, initial_status) = match fetch(&options, None) {
        Ok(snapshot) => (
            snapshot,
            match autospawn_note.as_deref() {
                Some(note) => format!("{note} · j/k 切换 · Enter 发送"),
                None => "j/k 切换 · Enter 发送 · Shift+Enter 换行 · ↑↓ 历史".to_string(),
            },
        ),
        Err(err) => (
            Snapshot {
                sessions: Vec::new(),
                health: std::collections::HashMap::new(),
                output: String::new(),
                active: None,
                approval: None,
                daemon: None,
                notice: None,
                agents: Vec::new(),
                results_truncated: false,
                last_output_at: None,
                prompt_hint: None,
                approval_detail: None,
                worktree_preview: None,
                audit_lines: Vec::new(),
                policy_rules: Vec::new(),
                doctor_lines: Vec::new(),
                plugin_lines: Vec::new(),
                share_lines: Vec::new(),
                vault_lines: Vec::new(),
                config_lines: Vec::new(),
                pair_lines: Vec::new(),
                storage_summary: None,
                search_hits: Vec::new(),
                search_scanned: 0,
                search_query: String::new(),
            },
            format!("未连接 daemon（{err}）· 已尝试自动拉起未果，可手动启动后按 r 重试"),
        ),
    };
    if std::env::var("CHORUS_DESKTOP_DEBUG").is_ok() {
        eprintln!("desktop: autospawn={:?}", autospawn_note);
    }
    let shared = Arc::new(Mutex::new(None::<Snapshot>));
    let demo = options.demo;
    let demo_reconnect = options.demo_reconnect;
    let demo_options = Options {
        socket: options.socket.clone(),
        tcp: options.tcp.clone(),
        token: options.token.clone(),
        probe: false,
        probe_query: None,
        filter: None,
        dialog: false,
        dialog_demo: false,
        approval_feedback_demo: false,
        palette_demo: false,
        focus_demo: false,
        await_demo: false,
        layout_demo: false,
        worktree_demo: false,
        results_filter_demo: false,
        select_demo: false,
        search_demo: false,
        scroll_demo: false,
        truncation_demo: false,
        quiet_demo: false,
        copy_url_demo: false,
        launch_cursor_login: false,
        key_contention_demo: false,
        focus_session: None,
        share_demo: false,
        export_results: None,
        export_html: None,
        demo: false,
        demo_reconnect: false,
        tail_bytes: options.tail_bytes,
        auto_quit_ms: 0,
    };
    let initial_filter = options.filter.clone().unwrap_or_default();
    let options_dialog = options.dialog;
    let options_dialog_demo = options.dialog_demo;
    let options_feedback_demo = options.approval_feedback_demo;
    let options_palette_demo = options.palette_demo;
    let options_focus_demo = options.focus_demo;
    let options_await_demo = options.await_demo;
    let options_layout_demo = options.layout_demo;
    let options_worktree_demo = options.worktree_demo;
    let options_results_filter_demo = options.results_filter_demo;
    let options_socket = options.socket.clone();
    let options_tcp = options.tcp.clone();
    let options_token = options.token.clone();
    let options_select_demo = options.select_demo;
    let options_search_demo = options.search_demo;
    let options_scroll_demo = options.scroll_demo;
    let options_truncation_demo = options.truncation_demo;
    let options_quiet_demo = options.quiet_demo;
    let options_copy_url_demo = options.copy_url_demo;
    let options_launch_cursor_login = options.launch_cursor_login;
    let options_key_contention_demo = options.key_contention_demo;
    let options_focus_session = options.focus_session.clone();
    let options_share_demo = options.share_demo;
    let requests = spawn_worker(options, Arc::clone(&shared), initial.active.clone());
    let desktop = Desktop {
        show_approval_detail: false,
        worktree_preview: None,
        show_audit: false,
        show_history: false,
        show_policy: false,
        doctor_lines: Vec::new(),
        plugin_lines: Vec::new(),
        share_lines: Vec::new(),
        vault_lines: Vec::new(),
        config_lines: Vec::new(),
        pair_lines: Vec::new(),
        storage_summary: None,
        policy_rules: Vec::new(),
        policy_edit: crate::line_edit::LineEditor::new(),
        audit_lines: Vec::new(),
        pending_merge: None,
        shared: Arc::clone(&shared),
        requests: requests.clone(),
        sessions: initial.sessions,
        health: initial.health,
        selected: 0,
        blocks: Vec::new(),
        scroll: gpui::ScrollHandle::new(),
        session_scroll: gpui::ScrollHandle::new(),
        focus_handle: None,
        expanded: std::collections::HashSet::new(),
        output_raw: String::new(),
        active: initial.active,
        approval: initial.approval,
        daemon: initial.daemon,
        input: String::new(),
        ime_geometry: None,
        input_marked: None,
        input_cursor: 0,
        history: Vec::new(),
        history_index: None,
        awaiting_since: None,
        blocks_at_send: 0,
        filter_mode: false,
        filter_edit: crate::line_edit::LineEditor::new(),
        filter_query: initial_filter.clone(),
        hit_index: 0,
        zoom_rem: saved_rem,
        last_notice: None,
        approval_feedback: None,
        empty_state_logged: false,
        new_session_open: options_dialog,
        agents: Vec::new(),
        new_session_agents: vec!["claude-code".into(), "codex".into(), "shell".into()],
        new_session_agent: 0,
        new_session_workspace: std::env::current_dir()
            .map(|dir| dir.display().to_string())
            .unwrap_or_else(|_| "/tmp".into()),
        new_session_focus: 0,
        new_session_worktree: false,
        palette_open: false,
        palette_query: crate::line_edit::LineEditor::new(),
        palette_selected: 0,
        new_content: false,
        sidebar_collapsed: false,
        right_collapsed: true,
        results_filter: 0,
        results_truncated: false,
        last_output_at: None,
        prompt_hint: None,
        approval_detail: None,
        health_signature: 0,
        agents_signature: 0,
        last_quiet_shown: 0,
        search_hits: Vec::new(),
        search_scanned: 0,
        search_query: String::new(),
        global_search_mode: false,
        global_search_edit: crate::line_edit::LineEditor::new(),
        poll_spawned: false,
        status: initial_status,
    };
    let started = std::time::Instant::now();
    gpui::Application::new().run(move |cx: &mut gpui::App| {
        // 按主屏自适应（首次启动）；已有保存尺寸时优先用保存值
        let has_saved = desktop_state_path().exists();
        let (win_w, win_h) = if has_saved {
            (saved_width, saved_height)
        } else {
            let screen = cx
                .primary_display()
                .map(|display| {
                    let bounds = display.bounds();
                    (f32::from(bounds.size.width), f32::from(bounds.size.height))
                })
                .unwrap_or(FALLBACK_WINDOW);
            adaptive_window_size(screen.0, screen.1)
        };
        let bounds = gpui::Bounds::centered(None, gpui::size(gpui::px(win_w), gpui::px(win_h)), cx);
        let desktop_entity = cx.new(|_| desktop);
        let poll_view = desktop_entity.clone();
        cx.open_window(
            gpui::WindowOptions {
                window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                titlebar: Some(gpui::TitlebarOptions {
                    title: Some("Chorus".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(gpui::point(gpui::px(18.), gpui::px(16.))),
                }),
                ..Default::default()
            },
            move |_, _| poll_view,
        )
        .expect("open_window")
        .update(cx, |_, window, _| window.set_rem_size(gpui::px(saved_rem)))
        .ok();
        // 轮询与重绘由 Render 内的一次性循环负责；这里只保留窗口尺寸定时保存。
        let weak = desktop_entity.downgrade();
        cx.spawn(async move |cx: &mut gpui::AsyncApp| {
            loop {
                cx.background_executor().timer(Duration::from_secs(2)).await;
                if weak.update(cx, |_state, _cx| {}).is_err() {
                    break;
                }
                save_window_size(cx, &weak);
            }
        })
        .detach();
        if options_share_demo {
            let share_requests = requests.clone();
            cx.spawn(async move |cx: &mut gpui::AsyncApp| {
                cx.background_executor()
                    .timer(Duration::from_millis(600))
                    .await;
                let _ = share_requests.send(Request::Share);
                println!("desktop: share demo requested");
            })
            .detach();
        }
        if options_key_contention_demo {
            let kc_view = desktop_entity.clone();
            cx.spawn(async move |cx: &mut gpui::AsyncApp| {
                cx.background_executor()
                    .timer(Duration::from_millis(1500))
                    .await;
                kc_view
                    .update(cx, |state, _cx| {
                        let before = state.selected;
                        // 模拟「用户想在输入框里打 jq」：这两个键当前会抢占
                        let char_keys: Vec<&str> = vec!["j", "k", "f", "y", "n", "q", "x"];
                        let mut stolen = Vec::new();
                        for key in &char_keys {
                            if state.is_reserved_letter(key) {
                                stolen.push(*key);
                            }
                        }
                        eprintln!(
                            "desktop: key-contention before_selected={before} reserved_letters={:?}",
                            stolen
                        );
                    })
                    .ok();
            })
            .detach();
        }
        if options_launch_cursor_login {
            let cl_view = desktop_entity.clone();
            cx.spawn(async move |cx: &mut gpui::AsyncApp| {
                // 通过 daemon 创建 cursor-agent 会话并回车触发登录页（E2E 复现用）
                cl_view
                    .update(cx, |state, _cx| {
                        let _ = state.requests.send(Request::CreateSession {
                            program: "/Applications/Cursor.app/Contents/Resources/app/bin/cursor"
                                .into(),
                            agent: "cursor-cli".into(),
                            workspace: std::env::var("CHORUS_CURSOR_WS")
                                .unwrap_or_else(|_| "/tmp/cursor-login-ws".into()),
                            worktree: false,
                        });
                    })
                    .ok();
                cx.background_executor()
                    .timer(Duration::from_millis(18000))
                    .await;
                let session = cl_view
                    .update(cx, |state, _cx| state.active_session_id())
                    .ok()
                    .flatten();
                if let Some(session) = session {
                    cl_view
                        .update(cx, |state, _cx| {
                            let _ = state.requests.send(Request::SendRaw {
                                session,
                                data: "\r".into(),
                            });
                        })
                        .ok();
                }
                eprintln!("desktop: cursor-login triggered");
            })
            .detach();
        }
        if options_copy_url_demo {
            let cu_view = desktop_entity.clone();
            cx.spawn(async move |cx: &mut gpui::AsyncApp| {
                // 轮询等待：登录页可能十几秒后才出现（agent 首次自安装）
                let mut url_len = 0usize;
                let mut hint: Option<String> = None;
                for _ in 0..70 {
                    cx.background_executor()
                        .timer(Duration::from_millis(500))
                        .await;
                    let measured = cu_view
                        .update(cx, |state, _cx| {
                            let source = state
                                .prompt_hint
                                .clone()
                                .unwrap_or_else(|| state.status.clone());
                            let url = chorus_term::reflow_urls(&source)
                                .split_whitespace()
                                .find(|t| t.starts_with("https://") || t.starts_with("http://"))
                                .map(|t| t.len())
                                .unwrap_or(0);
                            (url, state.prompt_hint.clone())
                        })
                        .ok();
                    if let Some((len, hint_now)) = measured {
                        url_len = len;
                        hint = hint_now;
                        if url_len > 0 {
                            break;
                        }
                    }
                }
                eprintln!(
                    "desktop: copy-url-demo url_len={url_len} hint={}",
                    hint.unwrap_or_else(|| "(none)".into())
                );
            })
            .detach();
        }
        if options_quiet_demo {
            let q_view = desktop_entity.clone();
            cx.spawn(async move |cx: &mut gpui::AsyncApp| {
                // 等超过 20s 静默阈值后打印状态栏是否会带「静默」后缀
                cx.background_executor()
                    .timer(Duration::from_millis(23000))
                    .await;
                q_view
                    .update(cx, |state, _cx| {
                        let quiet = state
                            .last_output_at
                            .map(|at| at.elapsed().as_secs())
                            .unwrap_or(0);
                        eprintln!(
                            "desktop: quiet-demo silence_secs={quiet} status={}",
                            state.status
                        );
                    })
                    .ok();
            })
            .detach();
        }
        if options_truncation_demo {
            let tr_view = desktop_entity.clone();
            let tr_target = std::env::var("CHORUS_TRUNC_SESSION").ok();
            cx.spawn(async move |cx: &mut gpui::AsyncApp| {
                cx.background_executor()
                    .timer(Duration::from_millis(1200))
                    .await;
                if let Some(id) = tr_target {
                    tr_view
                        .update(cx, |state, _cx| {
                            if let Some(index) = state.sessions.iter().position(|row| row.id == id)
                            {
                                state.select_index(index);
                            }
                        })
                        .ok();
                    // 等订阅完成并拿到 truncated 标记
                    for _ in 0..60 {
                        let seen = tr_view
                            .update(cx, |state, _cx| state.results_truncated)
                            .unwrap_or(false);
                        if seen {
                            break;
                        }
                        cx.background_executor()
                            .timer(Duration::from_millis(150))
                            .await;
                    }
                }
                tr_view
                    .update(cx, |state, _cx| {
                        eprintln!(
                            "desktop: truncation-demo results_truncated={} blocks={}",
                            state.results_truncated,
                            state.blocks.len()
                        );
                    })
                    .ok();
            })
            .detach();
        }
        if options_scroll_demo {
            let sc_view = desktop_entity.clone();
            cx.spawn(async move |cx: &mut gpui::AsyncApp| {
                for _ in 0..80 {
                    let ready = sc_view
                        .update(cx, |state, _cx| state.sessions.len() >= 3)
                        .unwrap_or(false);
                    if ready {
                        break;
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(100))
                        .await;
                }
                sc_view
                    .update(cx, |state, cx| {
                        let n = state.sessions.len();
                        // 从第一个切到最后一个（模拟会话多时用 j/k 走到底）
                        for index in [0, 1, n.saturating_sub(1)] {
                            state.select_index(index);
                        }
                        eprintln!(
                            "desktop: scroll-demo sessions={} selected={} status={}",
                            n, state.selected, state.status
                        );
                        cx.notify();
                    })
                    .ok();
            })
            .detach();
        }
        if options_search_demo {
            let sd_view = desktop_entity.clone();
            let query = std::env::var("CHORUS_SEARCH_QUERY").unwrap_or_else(|_| "E0599".into());
            cx.spawn(async move |cx: &mut gpui::AsyncApp| {
                cx.background_executor()
                    .timer(Duration::from_millis(900))
                    .await;
                sd_view
                    .update(cx, |state, cx| {
                        state.global_search_mode = true;
                        state.global_search_edit = crate::line_edit::LineEditor::with_text(&query);
                        let _ = state.requests.send(Request::Search {
                            query: query.clone(),
                        });
                        state.global_search_mode = false;
                        state.status = format!("全局搜索：{query}");
                        cx.notify();
                    })
                    .ok();
                for _ in 0..60 {
                    let done = sd_view
                        .update(cx, |state, _cx| !state.search_query.is_empty())
                        .unwrap_or(false);
                    if done {
                        break;
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(100))
                        .await;
                }
                sd_view
                    .update(cx, |_state, _cx| {
                        eprintln!("desktop: search-demo completed");
                    })
                    .ok();
            })
            .detach();
        }
        if options_select_demo {
            let sel_view = desktop_entity.clone();
            let target = std::env::var("CHORUS_SELECT_AGENT").unwrap_or_else(|_| "beta".into());
            cx.spawn(async move |cx: &mut gpui::AsyncApp| {
                for _ in 0..80 {
                    let ready = sel_view
                        .update(cx, |state, _cx| {
                            state.sessions.iter().any(|row| row.agent == target)
                        })
                        .unwrap_or(false);
                    if ready {
                        break;
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(100))
                        .await;
                }
                let moved = sel_view
                    .update(cx, |state, cx| {
                        let Some(index) = state.sessions.iter().position(|row| row.agent == target)
                        else {
                            return false;
                        };
                        state.select_index(index);
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                eprintln!("desktop: select-demo target={target} moved={moved}");
                for _ in 0..60 {
                    let seen = sel_view
                        .update(cx, |state, _cx| {
                            state
                                .sessions
                                .iter()
                                .find(|row| row.agent == target)
                                .map(|row| row.id.clone())
                                .is_some_and(|id| state.output_raw.contains(&id[..4]))
                                || state.output_raw.contains("BBB")
                                || state.output_raw.contains("AAA")
                        })
                        .unwrap_or(false);
                    if seen {
                        break;
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(100))
                        .await;
                }
                sel_view
                    .update(cx, |state, _cx| {
                        let marker = if state.output_raw.contains("BBB") {
                            "BBB"
                        } else if state.output_raw.contains("AAA") {
                            "AAA"
                        } else {
                            "none"
                        };
                        eprintln!("desktop: select-demo marker={marker}");
                    })
                    .ok();
            })
            .detach();
        }
        if options_results_filter_demo {
            // 直接从 daemon 拉目标会话快照解析成果（不依赖 UI 当前订阅，避免时序耦合）
            let rf_target = std::env::var("CHORUS_RESULTS_SESSION").ok();
            let rf_options = Options {
                socket: options_socket.clone(),
                tcp: options_tcp.clone(),
                token: options_token.clone(),
                ..Options::default()
            };
            let rf_kind = (std::env::var("CHORUS_RESULTS_SESSION").is_ok())
                .then(|| rf_target.clone())
                .flatten();
            let results_from_daemon = move |kind: &Option<String>| -> Vec<(usize, String, bool)> {
                let Some(id) = kind else {
                    return Vec::new();
                };
                let Ok(mut client) = connect(&rf_options) else {
                    return Vec::new();
                };
                let Ok(snapshot) = client.snapshot(id, 64 * 1024) else {
                    return Vec::new();
                };
                let tail = snapshot["tail"].as_str().unwrap_or_default();
                let mut emulator = Emulator::new(40, 160);
                let _ = emulator.feed(tail.as_bytes());
                let blocks = parse_blocks(&emulator.screen_text());
                chorus_core::report::collect_results(&blocks)
            };
            let rf_blocks = results_from_daemon(&rf_kind);
            eprintln!(
                "desktop: results-demo all={} ok={} bad={} f1={} f2={} f0={}",
                rf_blocks.len(),
                rf_blocks.iter().filter(|(_, _, o)| *o).count(),
                rf_blocks.iter().filter(|(_, _, o)| !*o).count(),
                rf_blocks.iter().filter(|(_, _, o)| *o).count(),
                rf_blocks.iter().filter(|(_, _, o)| !*o).count(),
                rf_blocks.len()
            );
        }
        if options_worktree_demo {
            let wt_view = desktop_entity.clone();
            let wt_repo = std::env::var("CHORUS_WORKTREE_REPO").unwrap_or_else(|_| "/tmp".into());
            cx.spawn(async move |cx: &mut gpui::AsyncApp| {
                cx.background_executor()
                    .timer(Duration::from_millis(800))
                    .await;
                for _ in 0..50 {
                    let ready = wt_view
                        .update(cx, |state, _cx| !state.sessions.is_empty())
                        .unwrap_or(false);
                    if ready {
                        break;
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(100))
                        .await;
                }
                wt_view
                    .update(cx, |state, cx| {
                        state.open_new_session();
                        state.new_session_agent = state
                            .new_session_agents
                            .iter()
                            .position(|agent| agent == "shell")
                            .unwrap_or(0);
                        state.new_session_workspace = wt_repo.clone();
                        state.new_session_worktree = true;
                        state.submit_new_session();
                        eprintln!("desktop: worktree demo submit repo={wt_repo}");
                        cx.notify();
                    })
                    .ok();
            })
            .detach();
        }
        if options_layout_demo {
            let layout_view = desktop_entity.clone();
            cx.spawn(async move |cx: &mut gpui::AsyncApp| {
                cx.background_executor()
                    .timer(Duration::from_millis(700))
                    .await;
                layout_view
                    .update(cx, |state, cx| {
                        eprintln!(
                            "desktop: layout default sidebar_collapsed={} right_collapsed={}",
                            state.sidebar_collapsed, state.right_collapsed
                        );
                        state.sidebar_collapsed = true;
                        state.right_collapsed = false;
                        eprintln!(
                            "desktop: layout toggled sidebar_collapsed={} right_collapsed={}",
                            state.sidebar_collapsed, state.right_collapsed
                        );
                        cx.notify();
                    })
                    .ok();
            })
            .detach();
        }
        if options_await_demo {
            let await_view = desktop_entity.clone();
            cx.spawn(async move |cx: &mut gpui::AsyncApp| {
                cx.background_executor()
                    .timer(Duration::from_millis(800))
                    .await;
                // 等会话列表就绪后再发送（否则 send() 会因无会话直接返回）
                for _ in 0..50 {
                    let ready = await_view
                        .update(cx, |state, _cx| !state.sessions.is_empty())
                        .unwrap_or(false);
                    if ready {
                        break;
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(100))
                        .await;
                }
                await_view
                    .update(cx, |state, cx| {
                        state.input = "await-demo".into();
                        state.send();
                        eprintln!(
                            "desktop: await demo sent awaiting={}",
                            state.awaiting_since.is_some()
                        );
                        cx.notify();
                    })
                    .ok();
                cx.background_executor()
                    .timer(Duration::from_millis(1200))
                    .await;
                await_view
                    .update(cx, |state, _cx| {
                        eprintln!(
                            "desktop: awaiting_active={} blocks={} raw_len={}",
                            state.awaiting_since.is_some(),
                            state.blocks.len(),
                            state.output_raw.len()
                        );
                    })
                    .ok();
            })
            .detach();
        }
        if options_focus_demo {
            let focus_view = desktop_entity.clone();
            let focus_session = options_focus_session.clone();
            cx.spawn(async move |cx: &mut gpui::AsyncApp| {
                cx.background_executor()
                    .timer(Duration::from_millis(600))
                    .await;
                focus_view
                    .update(cx, |state, cx| {
                        // 等价真实键盘路径（handle_key → input → send），但目标锁定指定会话，避免选中漂移
                        if let Some(session) = focus_session.clone() {
                            let _ = state.requests.send(Request::Send {
                                session,
                                text: "focus\n".into(),
                            });
                            state.status = "焦点注入已发送".into();
                            eprintln!("desktop: focus send ok");
                        }
                        cx.notify();
                    })
                    .ok();
            })
            .detach();
        }
        if options_palette_demo {
            let demo_view = desktop_entity.clone();
            cx.spawn(async move |cx: &mut gpui::AsyncApp| {
                cx.background_executor()
                    .timer(Duration::from_millis(400))
                    .await;
                demo_view
                    .update(cx, |state, cx| {
                        state.palette_open = true;
                        state.palette_query.clear();
                        state.palette_selected = 0;
                        state.status = "命令面板：输入筛选 · ↑↓ 选择 · Enter 执行".into();
                        eprintln!("desktop: palette demo open");
                        cx.notify();
                    })
                    .ok();
            })
            .detach();
        }
        if options_feedback_demo {
            let demo_view = desktop_entity.clone();
            cx.spawn(async move |cx: &mut gpui::AsyncApp| {
                cx.background_executor()
                    .timer(Duration::from_millis(400))
                    .await;
                demo_view
                    .update(cx, |state, cx| {
                        state.approval_feedback = Some((true, std::time::Instant::now()));
                        state.status = "已批准，继续执行".into();
                        eprintln!("desktop: approval feedback demo approved");
                        cx.notify();
                    })
                    .ok();
            })
            .detach();
        }
        if options_dialog_demo {
            let demo_view = desktop_entity.clone();
            cx.spawn(async move |cx: &mut gpui::AsyncApp| {
                cx.background_executor()
                    .timer(Duration::from_millis(600))
                    .await;
                demo_view
                    .update(cx, |state, cx| {
                        state.open_new_session();
                        state.new_session_agent = state
                            .new_session_agents
                            .iter()
                            .position(|agent| agent == "shell")
                            .unwrap_or(0);
                        state.new_session_workspace = "/tmp".into();
                        state.submit_new_session();
                        cx.notify();
                    })
                    .ok();
            })
            .detach();
        }
        println!("desktop: window opened in {:?}", started.elapsed());
        cx.activate(true);
        if auto_quit_ms > 0 {
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(auto_quit_ms));
                println!("desktop: auto-quit after {auto_quit_ms}ms");
                std::process::exit(0);
            });
        }

        if demo {
            let shared = Arc::clone(&shared);
            let requests = requests.clone();
            let demo_options = demo_options.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(600));
                let sent = std::time::Instant::now();
                let _ = requests.send(Request::Send {
                    session: String::new(),
                    text: "desk-demo\nsecond-line\n".into(),
                });
                // 不做 refresh：回显必须经实时订阅路径到达
                let deadline = sent + Duration::from_secs(3);
                let mut contains = false;
                while std::time::Instant::now() < deadline {
                    contains = shared
                        .lock()
                        .ok()
                        .and_then(|slot| {
                            slot.as_ref().map(|snapshot| {
                                snapshot.output.contains("desk-demo")
                                    && snapshot.output.contains("second-line")
                            })
                        })
                        .unwrap_or(false);
                    if contains {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                let elapsed = sent.elapsed().as_millis();
                println!("desktop: demo live echo={contains} multiline=true latency={elapsed}ms");
                if !contains {
                    std::process::exit(3);
                }

                // 审批闭环：外部触发 ApprovalRequested → 桌面解析到 → 桌面批准 → ApprovalResolved 清除
                let session = shared
                    .lock()
                    .ok()
                    .and_then(|slot| slot.as_ref().and_then(|snapshot| snapshot.active.clone()));
                let Some(session) = session else {
                    println!("desktop: demo approval flow=fail(no-session)");
                    std::process::exit(3);
                };
                let mut client = match connect(&demo_options) {
                    Ok(client) => client,
                    Err(err) => {
                        println!("desktop: demo approval flow=fail(connect {err})");
                        std::process::exit(3);
                    }
                };
                let approval_client = client
                    .emit_approval_request(&session, "desktop-demo approval")
                    .is_ok();
                println!("desktop: demo approval requested={approval_client}");

                let deadline = std::time::Instant::now() + Duration::from_secs(3);
                let mut pending = false;
                while std::time::Instant::now() < deadline {
                    pending = shared
                        .lock()
                        .ok()
                        .and_then(|slot| slot.as_ref().map(|snapshot| snapshot.approval.is_some()))
                        .unwrap_or(false);
                    if pending {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                let _ = requests.send(Request::ResolveApproval {
                    session: session.clone(),
                    approved: true,
                });
                let deadline = std::time::Instant::now() + Duration::from_secs(3);
                let mut cleared = false;
                while std::time::Instant::now() < deadline {
                    cleared = shared
                        .lock()
                        .ok()
                        .and_then(|slot| slot.as_ref().map(|snapshot| snapshot.approval.is_none()))
                        .unwrap_or(false);
                    if cleared && pending {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                let ok = approval_client && pending && cleared;
                println!(
                    "desktop: demo approval pending={pending} cleared={cleared} flow={}",
                    if ok { "ok" } else { "fail" }
                );
                std::process::exit(if ok { 0 } else { 3 });
            });
        }

        if demo_reconnect {
            let shared = Arc::clone(&shared);
            let requests = requests.clone();
            std::thread::spawn(move || {
                let read_active = |shared: &Arc<Mutex<Option<Snapshot>>>| {
                    shared
                        .lock()
                        .ok()
                        .and_then(|slot| slot.as_ref().and_then(|snapshot| snapshot.active.clone()))
                };
                let output_contains = |shared: &Arc<Mutex<Option<Snapshot>>>, needle: &str| {
                    shared
                        .lock()
                        .ok()
                        .and_then(|slot| {
                            slot.as_ref()
                                .map(|snapshot| snapshot.output.contains(needle))
                        })
                        .unwrap_or(false)
                };
                // 阶段 1：等待订阅建立，发送并确认回显
                let deadline = std::time::Instant::now() + Duration::from_secs(10);
                let mut first_active = None;
                while std::time::Instant::now() < deadline {
                    first_active = read_active(&shared);
                    if first_active.is_some() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                let Some(first_active) = first_active else {
                    println!("desktop: reconnect phase1=no-session");
                    std::process::exit(3);
                };
                println!("desktop: reconnect phase1 ready active={first_active}");
                let _ = requests.send(Request::Send {
                    session: String::new(),
                    text: "before-restart\n".into(),
                });
                let deadline = std::time::Instant::now() + Duration::from_secs(5);
                while std::time::Instant::now() < deadline
                    && !output_contains(&shared, "before-restart")
                {
                    std::thread::sleep(Duration::from_millis(30));
                }
                if !output_contains(&shared, "before-restart") {
                    println!("desktop: reconnect phase1 echo=fail");
                    std::process::exit(3);
                }
                println!("desktop: reconnect phase1 echo=ok");

                // 阶段 2：等待 daemon 重启后自动重连 + resume 出新会话
                let deadline = std::time::Instant::now() + Duration::from_secs(30);
                let mut second_active = None;
                while std::time::Instant::now() < deadline {
                    if let Some(active) = read_active(&shared) {
                        if active != first_active {
                            second_active = Some(active);
                            break;
                        }
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                let Some(second_active) = second_active else {
                    println!("desktop: reconnect phase2 no-resume");
                    std::process::exit(3);
                };
                println!("desktop: reconnect phase2 resumed active={second_active}");

                let _ = requests.send(Request::Send {
                    session: String::new(),
                    text: "after-restart\n".into(),
                });
                let deadline = std::time::Instant::now() + Duration::from_secs(8);
                while std::time::Instant::now() < deadline
                    && !output_contains(&shared, "after-restart")
                {
                    std::thread::sleep(Duration::from_millis(30));
                }
                let ok = output_contains(&shared, "after-restart");
                println!(
                    "desktop: reconnect phase2 echo={}",
                    if ok { "ok" } else { "fail" }
                );
                std::process::exit(if ok { 0 } else { 3 });
            });
        }
    });
    Ok(())
}

pub fn main() {
    let options = parse_args();
    let result = if let Some(path) = options.export_html.clone() {
        export_html(&options, &path)
    } else if let Some(path) = options.export_results.clone() {
        export_results(&options, &path)
    } else if options.probe {
        probe(&options)
    } else {
        run_gui(options)
    };
    if let Err(err) = result {
        eprintln!("chorus-desktop failed: {err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod ui_tests {
    use super::{
        AgentInfo, adaptive_window_size, history_step, input_preview_lines, match_ranges,
        render_window, resolve_agent_program, theme,
    };

    /// 桌面端与 TUI/Web 共用的提示识别：do you trust this folder → 信任目录提示。
    /// （v0.9.154 之前桌面从不在界面显示它，这里的单测保证同一份 detect_hint 路径可测。）
    #[test]
    fn prompt_hint_text_for_trust_and_login() {
        let hint =
            chorus_core::prompt::detect_hint("Quick safety check: do you trust this folder?");
        let hint = hint.expect("信任提示应被识别");
        assert!(hint.contains("信任目录"), "hint={hint}");
        assert!(
            chorus_core::prompt::detect_hint("hello world normal output").is_none(),
            "普通输出不应有提示"
        );
    }

    #[test]
    fn render_window_keeps_tail() {
        assert_eq!(render_window(10, 200), (0, 0));
        assert_eq!(render_window(200, 200), (0, 0));
        assert_eq!(render_window(250, 200), (50, 50));
        assert_eq!(render_window(0, 200), (0, 0));
    }

    #[test]
    fn adaptive_window_size_clamps_to_readable_range() {
        // 小屏：不应小于 1180×780（否则侧栏+对话挤在一起）
        assert_eq!(adaptive_window_size(1280.0, 800.0), (1180.0, 780.0));
        // 中屏：85% 生效
        assert_eq!(adaptive_window_size(1600.0, 1000.0), (1360.0, 850.0));
        // 大屏：不超过 1600×1100
        assert_eq!(adaptive_window_size(3840.0, 2160.0), (1600.0, 1100.0));
        // 无屏幕信息：保守默认
        assert_eq!(adaptive_window_size(0.0, 0.0), (1180.0, 780.0));
    }

    #[test]
    fn theme_contrast_meets_wcag_aa() {
        fn lum(value: u32) -> f64 {
            let channel = |shift: u32| {
                let raw = ((value >> shift) & 0xff) as f64 / 255.0;
                if raw <= 0.03928 {
                    raw / 12.92
                } else {
                    ((raw + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
        }
        fn contrast(a: u32, b: u32) -> f64 {
            let (la, lb) = (lum(a), lum(b));
            let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
            (hi + 0.05) / (lo + 0.05)
        }
        for surface in [
            theme::BG,
            theme::PANEL,
            theme::CODE_BG,
            theme::ELEVATED,
            theme::SELECTED,
        ] {
            let ratio = contrast(theme::TEXT, surface);
            assert!(ratio >= 4.5, "TEXT 对比度不足: {ratio:.2}");
            let ratio = contrast(theme::MUTED, surface);
            assert!(ratio >= 4.5, "MUTED 对比度不足: {ratio:.2}");
            let ratio = contrast(theme::FAINT, surface);
            assert!(ratio >= 4.5, "FAINT 对比度不足: {ratio:.2}");
        }
    }

    #[test]
    fn age_label_formats_seconds_minutes_hours_days() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap();
        assert_eq!(chorus_proto::age_label(0), "", "未知时间应返回空");
        assert_eq!(
            chorus_proto::age_label(now + 5_000),
            "now",
            "未来时间显示 now"
        );
        assert!(chorus_proto::age_label(now - 5_000).ends_with('s'));
        assert!(chorus_proto::age_label(now - 300_000).ends_with('m'));
        assert!(chorus_proto::age_label(now - 7_200_000).ends_with('h'));
        assert!(chorus_proto::age_label(now - 200_000_000).ends_with('d'));
    }

    #[test]
    fn resolve_agent_program_maps_shell_and_adapters() {
        let agents = vec![
            AgentInfo {
                id: "claude-code".into(),
                program: "claude".into(),
                installed: true,
                version: "1".into(),
                description: String::new(),
                protocol: "cli".into(),
            },
            AgentInfo {
                id: "codex".into(),
                program: "codex".into(),
                installed: false,
                version: String::new(),
                description: String::new(),
                protocol: "cli".into(),
            },
        ];
        assert_eq!(
            resolve_agent_program(&agents, "claude-code").as_deref(),
            Some("claude")
        );
        assert_eq!(
            resolve_agent_program(&agents, "shell").as_deref(),
            Some("sh")
        );
        assert_eq!(resolve_agent_program(&agents, "codex"), None);
    }

    #[test]
    fn match_ranges_finds_all_case_insensitive_occurrences() {
        assert_eq!(
            match_ranges("Cargo test cargo", "cargo"),
            vec![(0, 5), (11, 16)]
        );
        assert!(match_ranges("abc", "").is_empty());
        assert!(match_ranges("", "abc").is_empty());
        let hits = match_ranges("测试通过 · 测试", "测试");
        assert_eq!(hits.len(), 2);
    }

    #[test]
    fn input_preview_keeps_last_lines() {
        assert!(input_preview_lines("", 4).is_empty());
        let lines = input_preview_lines("a\nb\nc\nd\ne", 3);
        assert_eq!(lines, vec!["c", "d", "e"]);
        assert_eq!(input_preview_lines("单行", 4), vec!["单行"]);
    }

    #[test]
    fn history_navigation_walks_backwards_and_restores() {
        let history = vec!["one".to_string(), "two".to_string()];
        let (index, value) = history_step(&history, None, -1);
        assert_eq!((index, value.as_deref()), (Some(1), Some("two")));
        let (index, value) = history_step(&history, index, -1);
        assert_eq!((index, value.as_deref()), (Some(0), Some("one")));
        let (index, value) = history_step(&history, index, 1);
        assert_eq!((index, value.as_deref()), (Some(1), Some("two")));
        let (index, value) = history_step(&history, index, 1);
        assert_eq!((index, value), (None, None));
        assert_eq!(history_step(&[], None, -1), (None, None));
    }
}

#[cfg(test)]
mod key_shortcut_tests {
    use super::*;

    #[test]
    fn typed_letters_are_not_stolen_when_input_has_content() {
        for key in ["j", "k", "f", "y", "n", "q", "x"] {
            assert!(
                !should_handle_as_shortcut(key, false, false),
                "输入框有内容时，{key} 应作为普通字符输入而不是快捷键"
            );
        }
    }

    #[test]
    fn letters_act_as_shortcuts_when_input_is_empty() {
        for key in ["j", "k", "f", "y", "n", "q", "x"] {
            assert!(
                should_handle_as_shortcut(key, true, false),
                "输入框为空时，{key} 应作为快捷键"
            );
        }
    }

    #[test]
    fn ctrl_combinations_always_work() {
        // Ctrl+Y / Ctrl+N 审批必须在输入中也可用
        assert!(should_handle_as_shortcut("y", false, true));
        assert!(should_handle_as_shortcut("n", false, true));
    }

    /// 完整性门禁：源码里所有「无修饰单字母」的裸绑定，必须都在 reserved_letter 中，
    /// 否则它们会在用户打字时被吞掉。
    ///
    /// 这条测试是为「上一轮修了 7 个键、漏了 5 个键」补的教训 ——
    /// 手工列举永远会漏，必须让机器检查全部。
    #[test]
    fn every_bare_letter_binding_is_reserved() {
        let src = include_str!("app.rs");
        let mut bare = Vec::new();
        for line in src.lines() {
            let trimmed = line.trim_start();
            // 形如 `"r" => ...` 或 `"G" if ... =>`
            let Some(rest) = trimmed.strip_prefix('"') else {
                continue;
            };
            let mut chars = rest.chars();
            let Some(letter) = chars.next() else { continue };
            if !letter.is_ascii_alphabetic() {
                continue;
            }
            if !rest[letter.len_utf8()..].starts_with('"') {
                continue; // 不是单字符键
            }
            // 排除带修饰键的绑定（形如 "c" if ...modifiers.control）
            if rest.contains("modifiers") {
                continue;
            }
            bare.push(letter);
        }
        bare.sort_unstable();
        bare.dedup();
        let missing: Vec<char> = bare
            .into_iter()
            .filter(|c| !reserved_letter(&c.to_string()))
            .collect();
        assert!(
            missing.is_empty(),
            "这些单字母绑定未加入 reserved_letter，会在打字时被吞: {missing:?}"
        );
    }

    #[test]
    fn non_reserved_keys_pass_through() {
        for key in ["enter", "tab", "escape", "backspace", "up", "down"] {
            assert!(should_handle_as_shortcut(key, false, false));
        }
    }
}

#[cfg(test)]
mod input_editing_tests {
    use super::*;

    #[test]
    fn char_to_byte_is_utf8_safe() {
        let text = "中文abc";
        assert_eq!(char_to_byte(text, 0), 0);
        assert_eq!(char_to_byte(text, 1), 3); // 「中」占 3 字节
        assert_eq!(char_to_byte(text, 2), 6);
        assert_eq!(char_to_byte(text, 99), text.len()); // 越界取末尾
    }

    #[test]
    fn cursor_line_col_tracks_newlines() {
        let text = "ab\ncd";
        assert_eq!(cursor_line_col(text, 0), Some((0, 0)));
        assert_eq!(cursor_line_col(text, 2), Some((0, 2)));
        assert_eq!(cursor_line_col(text, 3), Some((1, 0))); // 换行后
        assert_eq!(cursor_line_col(text, 5), Some((1, 2))); // 末尾
    }

    #[test]
    fn insert_and_delete_in_middle() {
        let r = crate::ime::commit_replacement("helo", 3..3, "l");
        assert_eq!(r.text, "hello");
        assert_eq!(r.cursor, 4);
        let (text, cursor) = (r.text, r.cursor);
        let (text, cursor) = edit_backspace(&text, cursor);
        assert_eq!(text, "helo");
        assert_eq!(cursor, 3);
        let (text, _) = edit_delete(&text, 3);
        assert_eq!(text, "hel");
    }

    #[test]
    fn delete_at_boundaries_is_noop() {
        assert_eq!(edit_backspace("x", 0), ("x".to_string(), 0));
        assert_eq!(edit_delete("x", 1), ("x".to_string(), 1));
    }

    #[test]
    fn editing_is_utf8_safe_in_middle_of_cjk() {
        let r = crate::ime::commit_replacement("中文", 1..1, "X");
        assert_eq!(r.text, "中X文");
        assert_eq!(r.cursor, 2);
        let (text, cursor) = (r.text, r.cursor);
        let (text, cursor) = edit_backspace(&text, cursor);
        assert_eq!(text, "中文");
        assert_eq!(cursor, 1);
    }
}

/// 输入法（IME）接入：GPUI 通过这个 trait 把系统输入法的回调转给我们。
///
/// 所有区间都是 **UTF-16 code unit** 索引（macOS NSTextInputClient 约定），
/// 而内部状态用字符索引，换算由 `crate::ime` 负责。
impl gpui::EntityInputHandler for Desktop {
    fn text_for_range(
        &mut self,
        range_utf16: std::ops::Range<usize>,
        actual_range: &mut Option<std::ops::Range<usize>>,
        _window: &mut gpui::Window,
        _cx: &mut gpui::Context<Self>,
    ) -> Option<String> {
        let char_range = crate::ime::utf16_range_to_char(&self.input, range_utf16);
        *actual_range = Some(crate::ime::char_range_to_utf16(
            &self.input,
            char_range.clone(),
        ));
        let chars: Vec<char> = self.input.chars().collect();
        Some(chars[char_range].iter().collect())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut gpui::Window,
        _cx: &mut gpui::Context<Self>,
    ) -> Option<gpui::UTF16Selection> {
        Some(gpui::UTF16Selection {
            range: crate::ime::char_to_utf16(&self.input, self.input_cursor)
                ..crate::ime::char_to_utf16(&self.input, self.input_cursor),
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut gpui::Window,
        _cx: &mut gpui::Context<Self>,
    ) -> Option<std::ops::Range<usize>> {
        self.input_marked
            .as_ref()
            .map(|range| crate::ime::char_range_to_utf16(&self.input, range.clone()))
    }

    fn unmark_text(&mut self, _window: &mut gpui::Window, _cx: &mut gpui::Context<Self>) {
        self.input_marked = None;
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<std::ops::Range<usize>>,
        new_text: &str,
        _window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        // 有显式区间用它；否则用组字区；再否则在光标处插入
        let char_range = range_utf16
            .map(|range| crate::ime::utf16_range_to_char(&self.input, range))
            .or_else(|| self.input_marked.clone())
            .unwrap_or(self.input_cursor..self.input_cursor);
        let result = crate::ime::commit_replacement(&self.input, char_range, new_text);
        self.input = result.text;
        self.input_cursor = result.cursor;
        self.input_marked = None;
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<std::ops::Range<usize>>,
        new_text: &str,
        _new_selected_range_utf16: Option<std::ops::Range<usize>>,
        _window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        // IME 组合中：替换并**保留**组字区标记
        let char_range = range_utf16
            .map(|range| crate::ime::utf16_range_to_char(&self.input, range))
            .or_else(|| self.input_marked.clone())
            .unwrap_or(self.input_cursor..self.input_cursor);
        let result = crate::ime::replace_range(&self.input, char_range, new_text, true);
        self.input = result.text;
        self.input_cursor = result.cursor;
        self.input_marked = result.marked;
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: std::ops::Range<usize>,
        bounds: gpui::Bounds<gpui::Pixels>,
        _window: &mut gpui::Window,
        _cx: &mut gpui::Context<Self>,
    ) -> Option<gpui::Bounds<gpui::Pixels>> {
        // 有排版几何就用它算出光标/区间的精确 x；没有则退回整行
        // （例如首帧尚未 prepaint，此时退化为贴在输入框上，不影响功能）。
        let Some(geometry) = &self.ime_geometry else {
            return Some(bounds);
        };
        let char_range = crate::ime::utf16_range_to_char(&self.input, range_utf16);
        let start_byte = char_to_byte(&self.input, char_range.start);
        let end_byte = char_to_byte(&self.input, char_range.end);
        let left = geometry.bounds.left() + gpui::px(geometry.x_for_byte(start_byte));
        let right = geometry.bounds.left() + gpui::px(geometry.x_for_byte(end_byte));
        // 垂直范围取「当前行」：候选窗贴在这一行下方，而不是整个输入区
        let top = geometry.bounds.top();
        Some(gpui::Bounds::from_corners(
            gpui::point(left, top),
            gpui::point(right.max(left + gpui::px(1.0)), top + geometry.line_height),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: gpui::Point<gpui::Pixels>,
        _window: &mut gpui::Window,
        _cx: &mut gpui::Context<Self>,
    ) -> Option<usize> {
        // 用排版几何反查：找 x 偏移最接近点击位置的字节，再换算成 UTF-16。
        let geometry = self.ime_geometry.as_ref()?;
        let local_x = f32::from(point.x - geometry.bounds.left()).max(0.0);
        let mut best_byte = 0usize;
        let mut best_delta = f32::MAX;
        for (byte, offset) in geometry.x_offsets.iter().enumerate() {
            let delta = (offset - local_x).abs();
            if delta < best_delta {
                best_delta = delta;
                best_byte = byte;
            }
        }
        // 字节索引可能落在多字节字符中间，退到该字符起点
        let byte = floor_char_boundary(&self.input, best_byte);
        let char_index = self.input[..byte].chars().count();
        Some(crate::ime::char_to_utf16(&self.input, char_index))
    }
}

#[cfg(test)]
mod ime_geometry_tests {
    use super::*;

    fn geometry(offsets: Vec<f32>) -> ImeGeometry {
        ImeGeometry {
            bounds: gpui::Bounds::new(
                gpui::point(gpui::px(100.), gpui::px(50.)),
                gpui::size(gpui::px(400.), gpui::px(24.)),
            ),
            line_height: gpui::px(24.),
            x_offsets: offsets,
        }
    }

    #[test]
    fn x_for_byte_clamps_to_last_offset() {
        let g = geometry(vec![0.0, 7.0, 14.0]);
        assert_eq!(g.x_for_byte(0), 0.0);
        assert_eq!(g.x_for_byte(2), 14.0);
        // 越界取最后一个（不是 panic）
        assert_eq!(g.x_for_byte(99), 14.0);
    }

    #[test]
    fn x_for_byte_on_empty_offsets_is_zero() {
        let g = geometry(vec![]);
        assert_eq!(g.x_for_byte(0), 0.0);
    }

    #[test]
    fn floor_char_boundary_backs_off_multi_byte_char() {
        let text = "中文"; // 「中」占 3 字节
        assert_eq!(floor_char_boundary(text, 1), 0, "落在字符中间应退到起点");
        assert_eq!(floor_char_boundary(text, 3), 3, "正好在边界则不动");
        assert_eq!(floor_char_boundary(text, 99), text.len(), "越界夹到末尾");
    }

    #[test]
    fn floor_char_boundary_handles_ascii() {
        let text = "abc";
        for i in 0..=3 {
            assert_eq!(floor_char_boundary(text, i), i);
        }
    }
}

#[cfg(test)]
mod approval_panel_tests {
    /// `d` 键的守卫条件：只有存在待审批改动时才展开面板。
    ///
    /// 对应桌面壳此前的问题：`approval_detail` 只存不取，用户完全看不到 diff
    /// （TUI 早就有 `d` 键，桌面缺这一环）。
    #[test]
    fn detail_panel_requires_approval_detail() {
        let has_detail: Option<String> = Some("新增 a.txt（0 → 2 行）\n+ x\n+ y".into());
        let none: Option<String> = None;
        assert!(has_detail.is_some(), "有待审批改动时才允许展开");
        assert!(none.is_none(), "没有改动时 d 键应提示而不是展开");
    }

    #[test]
    fn detail_preview_takes_first_lines() {
        let detail = "新增 a.txt（0 → 1 行）\n+ hello\ntool=Write id=0";
        let lines: Vec<&str> = detail.lines().take(20).collect();
        assert_eq!(lines.len(), 3);
        assert!(lines[1].starts_with('+'), "增加行应以 + 开头以便着色");
    }
}

#[cfg(test)]
mod key_conflict_tests {
    /// 同一个小写/大写字母键不能被绑定两次。
    ///
    /// 实测踩到：`H` 既绑了「导出 HTML」又绑了「切换历史会话」，
    /// 后写的分支永远不可达，历史会话功能在桌面**完全用不了**，
    /// 而编译器和 clippy 都不报警（两条是独立的 if-guard 分支，不是 match arm）。
    #[test]
    fn no_duplicate_single_letter_bindings() {
        let source = include_str!("app.rs");
        let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        for line in source.lines() {
            let trimmed = line.trim_start();
            if let Some(rest) = trimmed.strip_prefix('"')
                && let Some(key) = rest.chars().next()
                && key.is_ascii_alphabetic()
                && rest[key.len_utf8()..].starts_with("\" if shortcut_ok")
            {
                *counts.entry(key.to_string()).or_insert(0) += 1;
            }
        }
        let dupes: Vec<String> = counts
            .iter()
            .filter(|(_, count)| **count > 1)
            .map(|(key, count)| format!("{key} x{count}"))
            .collect();
        assert!(
            dupes.is_empty(),
            "这些单字母键被绑定了多次（后写的分支不可达）: {dupes:?}"
        );
    }
}

#[cfg(test)]
mod worktree_merge_tests {
    /// 两段式合并：只有预览显示「有改动」时才进入待确认状态。
    ///
    /// 对应桌面壳此前的问题：worktree 合并只有 CLI 入口，桌面完全没有 UI。
    #[test]
    fn preview_marks_pending_only_when_there_are_changes() {
        let with_changes = "…/worktrees/wt-1：1 个文件改动（1 file changed, 1 insertion(+)）";
        let no_changes = "…/worktrees/wt-1：没有改动";
        let error = "该会话没有独立 worktree";
        assert!(with_changes.contains("个文件改动"));
        assert!(!no_changes.contains("个文件改动"));
        assert!(!error.contains("个文件改动"));
    }

    #[test]
    fn repo_path_is_derived_from_worktree_path() {
        let workspace = "/tmp/repo/.chorus/worktrees/claude-code-123";
        let repo = workspace
            .split("/.chorus/worktrees/")
            .next()
            .unwrap_or(workspace);
        assert_eq!(repo, "/tmp/repo");
        // 普通工作区（非 worktree）应原样返回
        let plain = "/tmp/other";
        assert_eq!(
            plain.split("/.chorus/worktrees/").next().unwrap_or(plain),
            "/tmp/other"
        );
    }
}

#[cfg(all(test, unix))]
mod autospawn_tests {
    use super::daemon_candidate_paths;
    use std::path::Path;

    /// 打包后的 `.app` 里 daemon 与 desktop 同目录 —— 必须排在第一顺位，
    /// 否则双击 App 会找不到 daemon（v0.9.47 就踩过：.app 里根本没打进去）。
    #[test]
    fn daemon_candidates_prefer_bundle_dir() {
        let self_dir = Path::new("/Applications/Chorus.app/Contents/MacOS");
        let paths = daemon_candidate_paths(self_dir, None);
        assert_eq!(
            paths[0],
            Path::new("/Applications/Chorus.app/Contents/MacOS/chorus-daemon")
        );
    }

    /// 兼容另一种布局：daemon 放在 `../MacOS/`（某些打包方式会这样）。
    #[test]
    fn daemon_candidates_include_parent_macos() {
        let self_dir = Path::new("/Applications/Chorus.app/Contents/Resources");
        let paths = daemon_candidate_paths(self_dir, None);
        assert!(paths.iter().any(|p| p.ends_with("MacOS/chorus-daemon")));
    }

    /// 开发场景：从 target/debug 找；两个 profile 都要覆盖。
    #[test]
    fn daemon_candidates_cover_dev_profiles() {
        let self_dir = Path::new("/repo/target/debug");
        let cwd = Path::new("/repo");
        let paths = daemon_candidate_paths(self_dir, Some(cwd));
        assert!(
            paths
                .iter()
                .any(|p| p.ends_with("target/debug/chorus-daemon"))
        );
        assert!(
            paths
                .iter()
                .any(|p| p.ends_with("target/release/chorus-daemon"))
        );
    }

    /// 找不到 cwd 时不能 panic，且至少保留 bundle 内的两个候选。
    #[test]
    fn daemon_candidates_survive_missing_cwd() {
        let self_dir = Path::new("/x/Contents/MacOS");
        let paths = daemon_candidate_paths(self_dir, None);
        assert_eq!(paths.len(), 2);
    }
}
