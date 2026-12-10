//! GPUI 桌面壳（MVP）：连接 daemon，展示会话列表与所选会话的终端输出。
//!
//! 用法：
//! - `--probe`：无窗口，打印会话快照 JSON（CI 用）
//! - 窗口模式：`j/k` 或 ↑/↓ 切换会话，直接键入字符进入输入缓冲，Enter 发送，`r` 刷新，`q` 退出
//! - `--demo`：窗口打开后自动演示「切换 + 发送 + 刷新」，用于端到端冒烟
//!
//! 说明：窗口为「快照 + 手动刷新」模型；实时事件流（订阅）留待后续迭代。

use std::path::PathBuf;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chorus_client::{DaemonClient, SessionRow};
use chorus_term::Emulator;
use gpui::AppContext as _;

const DEFAULT_TAIL_BYTES: usize = 8 * 1024;

/// 对话区最多渲染的块数（更早的内容折叠，避免长会话全量布局造成卡顿）。
const MAX_RENDERED_BLOCKS: usize = 200;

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
    /// 更弱的提示文本。
    pub const FAINT: u32 = 0x5c6773;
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

/// 会话输出解析出的内容块：对话优先，代码/命令默认折叠。
#[derive(Clone, Debug, PartialEq)]
enum Block {
    /// agent 的对话文本（保留空行分组）。
    Agent { lines: Vec<String>, success: bool },
    /// 用户消息（来自终端回声的 `>` / `›` 行）。
    User { lines: Vec<String> },
    /// 一条命令及其实输出（默认折叠，只显示命令与摘要）。
    Command {
        cmd: String,
        output: Vec<String>,
        ok: Option<bool>,
    },
    /// 最终态成果卡（测试通过/构建成功/失败等），比普通消息更醒目。
    Result {
        title: String,
        detail: String,
        ok: bool,
    },
}

/// 从一段 agent 文本中识别「最终成果」：只在短段落且含明确结果关键词时升级为成果卡。
fn classify_result(lines: &[String]) -> Option<(String, String, bool)> {
    if lines.len() > 3 {
        return None;
    }
    let joined = lines.join(" ").trim().to_string();
    if joined.is_empty() {
        return None;
    }
    if let Some(index) = joined.find("test result: ok") {
        let tail = joined[index + "test result: ok".len()..].trim();
        let passed = tail
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .trim_start_matches('.')
            .trim()
            .to_string();
        let title = if passed.is_empty() {
            "测试通过".to_string()
        } else {
            format!("测试通过 · {passed}")
        };
        return Some((title, joined, true));
    }
    if joined.contains("test result: FAILED") || joined.contains("FAILED") {
        return Some(("测试失败".into(), joined, false));
    }
    if joined.contains("check-docs OK") {
        return Some(("文档一致性检查通过".into(), joined, true));
    }
    if joined.contains("build-wasm OK") {
        return Some(("WASM 构建成功".into(), joined, true));
    }
    if joined.contains("全部通过") || joined.starts_with("✓") {
        return Some(("全部通过".into(), joined, true));
    }
    if joined.contains("error:") && joined.len() < 160 {
        return Some(("执行失败".into(), joined, false));
    }
    None
}

/// 把终端屏幕文本解析成对话块（纯文本启发式，不依赖具体 agent）。
fn parse_blocks(text: &str) -> Vec<Block> {
    let mut blocks: Vec<Block> = Vec::new();
    let mut text_lines: Vec<String> = Vec::new();

    fn flush_paragraph(
        blocks: &mut Vec<Block>,
        merged: &mut Vec<String>,
        paragraph: &mut Vec<String>,
    ) {
        while paragraph.last().is_some_and(|line| line.trim().is_empty()) {
            paragraph.pop();
        }
        if paragraph.is_empty() {
            return;
        }
        if let Some((title, detail, ok)) = classify_result(paragraph) {
            if !merged.is_empty() {
                push_agent(blocks, std::mem::take(merged));
            }
            blocks.push(Block::Result { title, detail, ok });
            paragraph.clear();
            return;
        }
        if !merged.is_empty() {
            merged.push(String::new());
        }
        merged.append(paragraph);
    }

    fn push_agent(blocks: &mut Vec<Block>, lines: Vec<String>) {
        let joined = lines.join("\n");
        let success = joined.contains("test result: ok")
            || joined.contains("✓")
            || joined.contains("全部通过")
            || joined.contains("passed")
            || joined.contains("测试通过");
        blocks.push(Block::Agent { lines, success });
    }

    let flush_text = |blocks: &mut Vec<Block>, buffer: &mut Vec<String>| {
        while buffer.last().is_some_and(|line| line.trim().is_empty()) {
            buffer.pop();
        }
        if buffer.is_empty() {
            return;
        }
        let taken = std::mem::take(buffer);
        // 同一轮 agent 输出合并为一条消息（内部保留空行分段），成果段落单独抽成卡片
        let mut merged: Vec<String> = Vec::new();
        let mut paragraph: Vec<String> = Vec::new();
        for line in taken {
            if line.trim().is_empty() {
                flush_paragraph(blocks, &mut merged, &mut paragraph);
            } else {
                paragraph.push(line);
            }
        }
        flush_paragraph(blocks, &mut merged, &mut paragraph);
        if !merged.is_empty() {
            push_agent(blocks, merged);
        }
    };

    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        let trimmed = line.trim_end();
        if let Some(cmd) = trimmed.strip_prefix("$ ") {
            flush_text(&mut blocks, &mut text_lines);
            let mut output = Vec::new();
            while let Some(next) = lines.peek() {
                let next_trimmed = next.trim_end();
                if next_trimmed.starts_with("$ ")
                    || next_trimmed.starts_with("> ")
                    || next_trimmed.starts_with("› ")
                {
                    break;
                }
                output.push((*next).to_string());
                lines.next();
            }
            while output.last().is_some_and(|line| line.trim().is_empty()) {
                output.pop();
            }
            let joined = output.join("\n");
            let ok = if joined.contains("test result: ok")
                || joined.contains("passed")
                || joined.contains("✓")
                || joined.contains("全部通过")
            {
                Some(true)
            } else if joined.contains("error")
                || joined.contains("FAIL")
                || joined.contains("failed")
            {
                Some(false)
            } else {
                None
            };
            let command_output = output.clone();
            let command_result = classify_result(&command_output);
            let ok = ok.or_else(|| command_result.as_ref().map(|(_, _, ok)| *ok));
            blocks.push(Block::Command {
                cmd: cmd.to_string(),
                output,
                ok,
            });
            // 命令结果若命中「成果」关键词，再补一张成果卡（细节仍在折叠命令卡里）
            if let Some((title, detail, ok)) = command_result {
                blocks.push(Block::Result { title, detail, ok });
            }
        } else if trimmed.starts_with("> ") || trimmed.starts_with("› ") {
            flush_text(&mut blocks, &mut text_lines);
            let prefix = if trimmed.starts_with("> ") { 2 } else { 4 };
            blocks.push(Block::User {
                lines: vec![trimmed[prefix..].to_string()],
            });
        } else {
            text_lines.push(line.to_string());
        }
    }
    flush_text(&mut blocks, &mut text_lines);
    blocks
}

#[cfg(test)]
mod block_tests {
    use super::{Block, parse_blocks};

    #[test]
    fn parses_agent_text_and_commands() {
        let text = "开始分析需求\n\n第二段说明\n$ cargo test --workspace\n\n test result: ok. 118 passed\n";
        let blocks = parse_blocks(text);
        assert_eq!(blocks.len(), 3, "{blocks:?}");
        assert_eq!(
            blocks[0],
            Block::Agent {
                lines: vec!["开始分析需求".into(), String::new(), "第二段说明".into()],
                success: false
            }
        );
        match &blocks[1] {
            Block::Command { cmd, ok, output } => {
                assert_eq!(cmd, "cargo test --workspace");
                assert_eq!(*ok, Some(true));
                assert!(output.iter().any(|line| line.contains("118 passed")));
            }
            other => panic!("expected command, got {other:?}"),
        }
    }

    #[test]
    fn parses_user_echo_as_message() {
        let blocks = parse_blocks("> 帮我修复这个 bug\n\n正在排查…\n");
        assert_eq!(blocks.len(), 2, "{blocks:?}");
        assert!(matches!(&blocks[0], Block::User { lines } if lines[0] == "帮我修复这个 bug"));
        assert!(matches!(&blocks[1], Block::Agent { .. }));
    }

    #[test]
    fn marks_failed_command() {
        let blocks = parse_blocks("$ ./build.sh\nerror: missing toolchain\nfailed\n");
        match &blocks[0] {
            Block::Command { ok, output, .. } => {
                assert_eq!(*ok, Some(false));
                assert_eq!(output.len(), 2);
            }
            other => panic!("expected command, got {other:?}"),
        }
    }

    #[test]
    fn upgrades_test_success_to_result_card() {
        // 命令块保留细节，同时补一张成果卡
        let blocks =
            parse_blocks("$ cargo test --workspace\ntest result: ok. 122 passed; 0 failed\n");
        assert_eq!(blocks.len(), 2, "{blocks:?}");
        assert!(matches!(&blocks[0], Block::Command { ok: Some(true), .. }));
        assert!(matches!(&blocks[1], Block::Result { ok: true, .. }));

        let blocks = parse_blocks("test result: ok. 122 passed; 0 failed\n");
        assert_eq!(blocks.len(), 1, "{blocks:?}");
        match &blocks[0] {
            Block::Result { title, ok, detail } => {
                assert!(*ok);
                assert!(title.contains("测试通过"), "{title}");
                assert!(detail.contains("122 passed"), "{detail}");
            }
            other => panic!("expected result, got {other:?}"),
        }
    }

    #[test]
    fn detects_failures_and_doc_checks_as_results() {
        assert!(matches!(
            &parse_blocks("test result: FAILED. 2 passed; 1 failed\n")[0],
            Block::Result { ok: false, .. }
        ));
        assert!(matches!(
            &parse_blocks("build-wasm OK: 244790 bytes\n")[0],
            Block::Result { ok: true, title, .. } if title.contains("WASM")
        ));
        assert!(matches!(
            &parse_blocks("error: missing toolchain\n")[0],
            Block::Result { ok: false, .. }
        ));
    }

    #[test]
    fn block_matching_is_case_insensitive_and_covers_all_kinds() {
        let blocks =
            parse_blocks("修复登录问题\n\n$ cargo test --workspace\ntest result: ok. 130 passed\n");
        assert!(super::block_matches(&blocks[0], "登录"));
        assert!(super::block_matches(&blocks[1], "CARGO TEST"));
        let results = super::parse_blocks("check-docs OK\n");
        assert!(super::block_matches(&results[0], "文档"));
        assert!(!super::block_matches(&blocks[0], "不存在"));
        assert!(super::block_matches(&blocks[0], "   "));
    }

    #[test]
    fn formats_timestamps_as_utc() {
        assert_eq!(super::format_timestamp(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(super::format_timestamp(86_400), "1970-01-02 00:00:00 UTC");
        assert_eq!(
            super::format_timestamp(1_796_932_282),
            super::format_timestamp(1_796_932_282)
        );
        let stamp = super::format_timestamp(1_796_932_282);
        assert!(stamp.starts_with("2026-12-"), "{stamp}");
    }

    #[test]
    fn command_success_detected_from_output() {
        let blocks = parse_blocks("$ ./scripts/check-docs.sh\ncheck-docs OK\n");
        assert!(matches!(&blocks[0], Block::Command { ok: Some(true), .. }));
    }

    #[test]
    fn results_markdown_lists_results_and_commands() {
        let blocks = parse_blocks(
            "我先跑测试。\n\n$ cargo test --workspace\ntest result: ok. 128 passed; 0 failed\n\n$ ./scripts/check-docs.sh\ncheck-docs OK\n",
        );
        let row = chorus_client::SessionRow {
            id: "s123".into(),
            agent: "claude".into(),
            workspace: "/tmp/project".into(),
            pid: 1,
            exit_code: None,
            interrupted: false,
        };
        let md = super::results_markdown(&row, &blocks, "unix:0");
        assert!(md.contains("# Chorus 会话成果"), "{md}");
        assert!(md.contains("## 成果（2）"), "{md}");
        assert!(md.contains("✅ 测试通过"), "{md}");
        assert!(md.contains("✅ 文档一致性检查通过"), "{md}");
        assert!(md.contains("## 命令（2）"), "{md}");
        assert!(md.contains("`cargo test --workspace` · 成功"), "{md}");
    }

    #[test]
    fn results_markdown_handles_empty_session() {
        let row = chorus_client::SessionRow {
            id: "s-empty".into(),
            agent: String::new(),
            workspace: "/tmp".into(),
            pid: 1,
            exit_code: Some(0),
            interrupted: false,
        };
        let md = super::results_markdown(&row, &[], "unix:1");
        assert!(md.contains("## 成果（0）"), "{md}");
        assert!(md.contains("_本次会话还没有可识别的成果"), "{md}");
        assert!(md.contains("已退出（code=0）"), "{md}");
    }

    #[test]
    fn render_window_keeps_tail() {
        assert_eq!(super::render_window(10, 200), (0, 0));
        assert_eq!(super::render_window(200, 200), (0, 0));
        assert_eq!(super::render_window(250, 200), (50, 50));
        assert_eq!(super::render_window(0, 200), (0, 0));
    }

    #[test]
    fn input_preview_keeps_last_lines() {
        assert!(super::input_preview_lines("", 4).is_empty());
        let lines = super::input_preview_lines("a\nb\nc\nd\ne", 3);
        assert_eq!(lines, vec!["c", "d", "e"]);
        assert_eq!(super::input_preview_lines("单行", 4), vec!["单行"]);
    }

    #[test]
    fn history_navigation_walks_backwards_and_restores() {
        let history = vec!["one".to_string(), "two".to_string()];
        let (index, value) = super::history_step(&history, None, -1);
        assert_eq!((index, value.as_deref()), (Some(1), Some("two")));
        let (index, value) = super::history_step(&history, index, -1);
        assert_eq!((index, value.as_deref()), (Some(0), Some("one")));
        let (index, value) = super::history_step(&history, index, -1);
        assert_eq!((index, value.as_deref()), (Some(0), Some("one")));
        let (index, value) = super::history_step(&history, index, 1);
        assert_eq!((index, value.as_deref()), (Some(1), Some("two")));
        let (index, value) = super::history_step(&history, index, 1);
        assert_eq!((index, value), (None, None));
        assert_eq!(super::history_step(&[], None, -1), (None, None));
    }

    #[test]
    fn collects_results_from_blocks() {
        let blocks = parse_blocks(
            "test result: ok. 124 passed; 0 failed\n\n普通说明\n\ntest result: FAILED. 1 failed\n",
        );
        let results = super::collect_results(&blocks);
        assert_eq!(results.len(), 2, "{results:?}");
        assert!(results[0].2);
        assert!(!results[1].2);
        assert!(results[0].1.contains("测试通过"));
    }

    #[test]
    fn empty_text_has_no_blocks() {
        assert!(parse_blocks("").is_empty());
        assert!(parse_blocks("   \n\n").is_empty());
    }
}

fn c(value: u32) -> gpui::Hsla {
    gpui::rgb(value).into()
}

#[derive(Clone)]
struct Options {
    socket: PathBuf,
    tcp: Option<String>,
    token: Option<String>,
    probe: bool,
    probe_query: Option<String>,
    export_results: Option<PathBuf>,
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
        export_results: None,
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
        None => DaemonClient::connect_unix(&options.socket)?,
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

#[derive(Clone)]
struct Snapshot {
    sessions: Vec<SessionRow>,
    output: String,
    active: Option<String>,
    approval: Option<String>,
    daemon: Option<String>,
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
        output,
        active,
        approval: None,
        daemon,
    })
}

/// 生成「本次会话产出了什么」的 Markdown 摘要（成果 + 命令清单）。
fn results_markdown(session: &SessionRow, blocks: &[Block], generated_at: &str) -> String {
    let results = collect_results(blocks);
    let commands: Vec<&Block> = blocks
        .iter()
        .filter(|block| matches!(block, Block::Command { .. }))
        .collect();
    let mut out = String::new();
    out.push_str("# Chorus 会话成果\n\n");
    out.push_str(&format!("- 会话: `{}`\n", session.id));
    out.push_str(&format!(
        "- agent: {}\n",
        if session.agent.is_empty() {
            "shell"
        } else {
            session.agent.as_str()
        }
    ));
    out.push_str(&format!("- 工作区: `{}`\n", session.workspace));
    out.push_str(&format!("- 生成时间: {generated_at}\n"));
    out.push_str(&format!(
        "- 状态: {}\n\n",
        match session.exit_code {
            Some(code) => format!("已退出（code={code}）"),
            None if session.interrupted => "可恢复（daemon 重启过）".to_string(),
            None => "运行中".to_string(),
        }
    ));

    out.push_str(&format!("## 成果（{}）\n\n", results.len()));
    if results.is_empty() {
        out.push_str("_本次会话还没有可识别的成果（测试/构建/文档检查完成后会自动汇总）_\n\n");
    } else {
        for (_, title, ok) in &results {
            out.push_str(&format!("- {} {}\n", if *ok { "✅" } else { "❌" }, title));
        }
        out.push('\n');
    }

    out.push_str(&format!("## 命令（{}）\n\n", commands.len()));
    if commands.is_empty() {
        out.push_str("_没有执行命令_\n");
    } else {
        for block in commands {
            if let Block::Command { cmd, output, ok } = block {
                let status = match ok {
                    Some(true) => "成功",
                    Some(false) => "失败",
                    None => "已完成",
                };
                out.push_str(&format!(
                    "- `{}` · {} · {} 行输出\n",
                    cmd,
                    status,
                    output.len()
                ));
            }
        }
    }
    out
}

fn export_markdown_for(
    client: &mut DaemonClient,
    row: &SessionRow,
    tail_bytes: usize,
    path: &std::path::Path,
) -> std::io::Result<()> {
    let snapshot = client.snapshot(&row.id, tail_bytes)?;
    let tail = render_tail(snapshot["tail"].as_str().unwrap_or_default());
    let blocks = parse_blocks(&tail);
    let markdown = results_markdown(row, &blocks, &human_timestamp());
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    std::fs::write(path, markdown)?;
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
    export_markdown_for(&mut client, row, options.tail_bytes, path)?;
    println!("{}", path.display());
    Ok(())
}

/// Unix 秒 → `YYYY-MM-DD HH:MM:SS UTC`（不引入 chrono，按 civil-from-days 算法）。
fn format_timestamp(unix_seconds: u64) -> String {
    let days = (unix_seconds / 86_400) as i64;
    let seconds_of_day = unix_seconds % 86_400;
    let hours = seconds_of_day / 3_600;
    let minutes = (seconds_of_day % 3_600) / 60;
    let seconds = seconds_of_day % 60;

    // Howard Hinnant 的 civil_from_days
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02} {hours:02}:{minutes:02}:{seconds:02} UTC")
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
        rows.push(serde_json::json!({
            "id": row.id,
            "agent": row.agent,
            "state": state_of(row),
            "interrupted": row.interrupted,
            "output_lines": tail.lines().count(),
            "last_line": last_line,
            "blocks": blocks,
            "matched": matched,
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
    },
    ExportResults {
        path: PathBuf,
    },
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
        let mut last_snapshot: Snapshot = Snapshot {
            sessions: Vec::new(),
            output: String::new(),
            active: None,
            approval: None,
            daemon: None,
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
                Ok(Request::Refresh) => needs_refresh = true,
                Ok(Request::CreateSession {
                    program,
                    agent,
                    workspace,
                }) => {
                    if let Some(active_client) = client.as_mut() {
                        match active_client.create(&program, &[], &agent, &workspace) {
                            Ok(id) => {
                                eprintln!("desktop: created session {id}");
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
                            match export_markdown_for(
                                active_client,
                                &row,
                                options.tail_bytes,
                                &path,
                            ) {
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
                    match active_client.list() {
                        Ok(sessions) => {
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
                                        eprintln!("desktop: resumed {old} -> {new_id}");
                                        selected = Some(new_id);
                                        needs_refresh = true;
                                        // 立即重新取列表，让新会话出现在 sessions 里再建订阅
                                        continue;
                                    }
                                    Err(err) => eprintln!("desktop: resume {old} failed: {err}"),
                                }
                            }
                            let active = selected
                                .clone()
                                .filter(|id| sessions.iter().any(|row| &row.id == id))
                                .or_else(|| {
                                    sessions
                                        .iter()
                                        .find(|row| row.exit_code.is_none() && !row.interrupted)
                                        .or_else(|| sessions.first())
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
                                        if snapshot["truncated"].as_bool() == Some(true) {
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
                                            for record in &replay {
                                                if let chorus_proto::Event::PtyChunk {
                                                    data, ..
                                                } = &record.event
                                                {
                                                    let _ = emulator.feed(data);
                                                }
                                            }
                                            if std::env::var("CHORUS_DESKTOP_DEBUG").is_ok() {
                                                eprintln!(
                                                    "desktop: subscribed {id} replay={} screen_len={}",
                                                    replay.len(),
                                                    emulator.screen_text().len()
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
                                changed = true;
                            }
                            chorus_proto::Event::SessionResized { rows, cols, .. } => {
                                emulator.resize(*rows, *cols);
                                changed = true;
                            }
                            chorus_proto::Event::ApprovalRequested {
                                session, reason, ..
                            } => {
                                last_snapshot.approval = Some(format!("{session}: {reason}"));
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

struct Desktop {
    shared: Arc<Mutex<Option<Snapshot>>>,
    requests: Sender<Request>,
    sessions: Vec<SessionRow>,
    selected: usize,
    blocks: Vec<Block>,
    scroll: gpui::ScrollHandle,
    expanded: std::collections::HashSet<usize>,
    output_raw: String,
    active: Option<String>,
    approval: Option<String>,
    daemon: Option<String>,
    input: String,
    history: Vec<String>,
    history_index: Option<usize>,
    awaiting_since: Option<std::time::Instant>,
    filter_mode: bool,
    filter_edit: String,
    filter_query: String,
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

/// 块的纯文本（用于搜索/过滤）。
fn block_text(block: &Block) -> String {
    match block {
        Block::Agent { lines, .. } => lines.join("\n"),
        Block::User { lines } => lines.join("\n"),
        Block::Command { cmd, output, .. } => format!("{cmd}\n{}", output.join("\n")),
        Block::Result { title, detail, .. } => format!("{title}\n{detail}"),
    }
}

/// 关键词匹配（大小写不敏感，空查询匹配全部）。
fn block_matches(block: &Block, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return true;
    }
    block_text(block).to_lowercase().contains(&query)
}

/// 从对话块中汇总「成果」清单（用于右侧成果面板）。
fn collect_results(blocks: &[Block]) -> Vec<(usize, String, bool)> {
    blocks
        .iter()
        .enumerate()
        .filter_map(|(index, block)| match block {
            Block::Result { title, ok, .. } => Some((index, title.clone(), *ok)),
            _ => None,
        })
        .collect()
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
    fn poll(&mut self) {
        let fresh = self
            .shared
            .lock()
            .ok()
            .and_then(|slot| slot.as_ref().cloned());
        if let Some(snapshot) = fresh {
            self.sessions = snapshot.sessions;
            self.active = snapshot.active;
            self.approval = snapshot.approval;
            self.daemon = snapshot.daemon;
            if snapshot.output != self.output_raw
                || self.output_raw.is_empty()
                || self.blocks.is_empty()
            {
                self.output_raw = snapshot.output;
                self.awaiting_since = None;
                let previous = self.blocks.len();
                self.blocks = parse_blocks(&self.output_raw);
                if self.blocks.len() != previous {
                    // 有新内容时贴底，符合对话阅读习惯
                    self.scroll.scroll_to_bottom();
                }
            }
            if self.sessions.is_empty() {
                self.selected = 0;
            } else if self.selected >= self.sessions.len() {
                self.selected = self.sessions.len() - 1;
            }
        }
    }

    fn refresh(&mut self) {
        let _ = self.requests.send(Request::Refresh);
        self.status = "刷新中…".into();
    }

    fn create_session(&mut self) {
        let workspace = std::env::current_dir()
            .map(|dir| dir.display().to_string())
            .unwrap_or_else(|_| "/tmp".into());
        let _ = self.requests.send(Request::CreateSession {
            program: "sh".into(),
            agent: "shell".into(),
            workspace,
        });
        self.status = "正在新建 shell 会话…".into();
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
            self.status = format!("已切换到 {}", short_id(&row.id));
        }
    }

    fn select_index(&mut self, index: usize) {
        if index < self.sessions.len() {
            self.selected = index;
            self.blocks.clear();
            self.output_raw.clear();
            if let Some(row) = self.sessions.get(index) {
                self.status = format!("已切换到 {}", short_id(&row.id));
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

    fn export(&mut self) {
        let Some(row) = self.sessions.get(self.selected) else {
            self.status = "没有可导出的会话".into();
            return;
        };
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let dir = std::env::var("HOME")
            .map(|home| PathBuf::from(home).join(".chorus-exports"))
            .unwrap_or_else(|_| std::env::temp_dir());
        let path = dir.join(format!("chorus-{}-{stamp}.md", short_id(&row.id)));
        let _ = self
            .requests
            .send(Request::ExportResults { path: path.clone() });
        self.status = format!("已导出成果到 {}", path.display());
    }

    fn resolve_approval(&mut self, approved: bool) {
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
        self.status = if approved {
            "已批准".into()
        } else {
            "已拒绝".into()
        };
    }

    fn send(&mut self) {
        let Some(row) = self.sessions.get(self.selected) else {
            self.status = "没有可发送的会话".into();
            return;
        };
        let mut text = std::mem::take(&mut self.input);
        if !text.ends_with('\n') {
            text.push('\n');
        }
        let session = row.id.clone();
        let _ = self.requests.send(Request::Send {
            session,
            text: text.clone(),
        });
        self.status = format!("已发送 {} 字符", text.trim_end().chars().count());
    }

    fn handle_key(&mut self, event: &gpui::KeyDownEvent, cx: &mut gpui::Context<Self>) {
        let key = event.keystroke.key.clone();
        let ch = event.keystroke.key_char.clone();
        // 搜索模式：输入进入过滤词，Enter 确认、Esc 取消
        if self.filter_mode {
            match key.as_str() {
                "enter" => {
                    self.filter_query = self.filter_edit.trim().to_string();
                    self.filter_mode = false;
                    self.status = if self.filter_query.is_empty() {
                        "已清除过滤".into()
                    } else {
                        format!("过滤: {}", self.filter_query)
                    };
                }
                "escape" => {
                    self.filter_mode = false;
                    self.filter_edit = self.filter_query.clone();
                    self.status = "已取消搜索".into();
                }
                "backspace" => {
                    self.filter_edit.pop();
                }
                _ => {
                    if let Some(text) = ch {
                        if !text.is_empty() && !event.keystroke.modifiers.modified() {
                            self.filter_edit.push_str(&text);
                        }
                    }
                }
            }
            cx.notify();
            return;
        }
        match key.as_str() {
            "/" => {
                self.filter_mode = true;
                self.filter_edit = self.filter_query.clone();
                self.status = "搜索会话内容（Enter 确认 / Esc 取消）".into();
            }
            "j" => self.select(1),
            "k" => self.select(-1),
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
            }
            "backspace" => {
                self.input.pop();
                self.history_index = None;
            }
            "escape" => {
                self.input.clear();
                self.history_index = None;
                self.status = "已清空输入".into();
            }
            "enter" if event.keystroke.modifiers.shift => self.input.push('\n'),
            "r" => self.refresh(),
            "e" => self.export(),
            "g" => self
                .scroll
                .set_offset(gpui::point(gpui::px(0.), gpui::px(0.))),
            "G" => self.scroll.scroll_to_bottom(),
            "enter" if !event.keystroke.modifiers.shift => self.send(),
            "y" => self.resolve_approval(true),
            "n" => self.resolve_approval(false),
            "q" => cx.quit(),
            _ => {
                if let Some(text) = ch {
                    if !text.is_empty() && !event.keystroke.modifiers.modified() {
                        self.input.push_str(&text);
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
        _window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        use gpui::{div, prelude::*, px};

        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(150))
                    .await;
                let alive = this
                    .update(cx, |state, cx| {
                        state.poll();
                        cx.notify();
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        })
        .detach();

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
                                    .child(short_id(&row.id)),
                            ),
                    )
                    .child(
                        div()
                            .mt_1()
                            .text_xs()
                            .text_color(c(theme::MUTED))
                            .child(workspace_name(&row.workspace)),
                    )
            })
            .collect::<Vec<_>>();

        let results = collect_results(&self.blocks);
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
                                        .line_height(px(20.))
                                        .text_color(c(theme::TEXT))
                                        .child(if line.is_empty() {
                                            " ".to_string()
                                        } else {
                                            line.clone()
                                        })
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
                                        .line_height(px(20.))
                                        .text_color(c(theme::TEXT))
                                        .child(if line.is_empty() {
                                            " ".to_string()
                                        } else {
                                            line.clone()
                                        })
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
            move |event: &gpui::KeyDownEvent, _window: &mut gpui::Window, cx: &mut gpui::App| {
                view.update(cx, |state, cx| state.handle_key(event, cx))
                    .ok();
            }
        };
        let refresh_view = view.clone();
        let create_view = view.clone();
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
                                                state.create_session();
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
                            .w(px(260.))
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
                                        div().text_xs().text_color(c(theme::FAINT)).child("j/k"),
                                    ),
                            )
                            .child(div().flex_1().overflow_hidden().px_2().children(sessions)),
                    )
                    // 对话主区
                    .child(
                        div()
                            .flex_1()
                            .h_full()
                            .flex()
                            .flex_col()
                            .child(if let Some(approval) = &self.approval {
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
                            } else {
                                div()
                            })
                            .when(
                                !self.filter_query.is_empty() || self.filter_mode,
                                |this| {
                                    let label = if self.filter_mode {
                                        format!("搜索: {}▌", self.filter_edit)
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
                                        div().text_sm().text_color(c(theme::FAINT)).child(
                                            if self.sessions.is_empty() {
                                                "还没有会话。点右上角「＋ 新建」开始，或按 q 退出。"
                                            } else {
                                                "这个会话还没有产出内容。在下方输入框中开始对话。"
                                            },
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
                                                                .map(|line| {
                                                                    div()
                                                                        .text_sm()
                                                                        .line_height(px(20.))
                                                                        .child(if line.is_empty() {
                                                                            " ".to_string()
                                                                        } else {
                                                                            line.clone()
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
                    .w(px(272.))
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
                                    .child(format!("成果 · {}", results.len())),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(c(theme::FAINT))
                                    .child("e 导出 · 点击定位"),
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
                            .child(if results.is_empty() {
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
                        "j/k 切换 · / 搜索 · Enter 发送 · e 导出 · y/n 审批 · q 退出",
                    ))
                    .child(
                        div()
                            .text_xs()
                            .text_color(c(theme::ACCENT))
                            .child(self.status.clone()),
                    ),
            )
    }
}

fn run_gui(options: Options) -> std::io::Result<()> {
    let auto_quit_ms = options.auto_quit_ms;
    // 双击启动时 daemon 可能还没起：窗口照常打开（空态 + 提示），后台线程会持续重连
    let (initial, initial_status) = match fetch(&options, None) {
        Ok(snapshot) => (
            snapshot,
            "j/k 切换 · Enter 发送 · Shift+Enter 换行 · ↑↓ 历史".to_string(),
        ),
        Err(err) => (
            Snapshot {
                sessions: Vec::new(),
                output: String::new(),
                active: None,
                approval: None,
                daemon: None,
            },
            format!("未连接 daemon（{err}）· 启动 daemon 后按 r 重试"),
        ),
    };
    let shared = Arc::new(Mutex::new(None::<Snapshot>));
    let demo = options.demo;
    let demo_reconnect = options.demo_reconnect;
    let demo_options = Options {
        socket: options.socket.clone(),
        tcp: options.tcp.clone(),
        token: options.token.clone(),
        probe: false,
        probe_query: None,
        export_results: None,
        demo: false,
        demo_reconnect: false,
        tail_bytes: options.tail_bytes,
        auto_quit_ms: 0,
    };
    let requests = spawn_worker(options, Arc::clone(&shared), initial.active.clone());
    let desktop = Desktop {
        shared: Arc::clone(&shared),
        requests: requests.clone(),
        sessions: initial.sessions,
        selected: 0,
        blocks: Vec::new(),
        scroll: gpui::ScrollHandle::new(),
        expanded: std::collections::HashSet::new(),
        output_raw: String::new(),
        active: initial.active,
        approval: initial.approval,
        daemon: initial.daemon,
        input: String::new(),
        history: Vec::new(),
        history_index: None,
        awaiting_since: None,
        filter_mode: false,
        filter_edit: String::new(),
        filter_query: String::new(),
        status: initial_status,
    };
    let started = std::time::Instant::now();
    gpui::Application::new().run(move |cx: &mut gpui::App| {
        let bounds = gpui::Bounds::centered(None, gpui::size(gpui::px(1180.), gpui::px(780.)), cx);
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
        .expect("open_window");
        // 单一轮询循环：读取后台线程发布的快照并重绘（150ms 足够顺滑，避免空转）
        let weak = desktop_entity.downgrade();
        cx.spawn(async move |cx: &mut gpui::AsyncApp| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(150))
                    .await;
                let alive = weak
                    .update(cx, |state, cx| {
                        state.poll();
                        cx.notify();
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        })
        .detach();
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

fn main() {
    let options = parse_args();
    let result = if let Some(path) = options.export_results.clone() {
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
