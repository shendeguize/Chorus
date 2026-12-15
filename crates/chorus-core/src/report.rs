//! 会话输出 → 对话块 / 成果 / Markdown 报告（各壳共用的纯逻辑）。
//!
//! 设计目标：ADE 以「对话 + 成果」为主、代码尽量隐藏。这里把终端文本解析成对话块
//! （agent 消息 / 用户消息 / 可折叠命令 / 成果卡），并生成可交付的成果 Markdown。

/// 会话输出解析出的内容块：对话优先，代码/命令默认折叠。
#[derive(Clone, Debug, PartialEq)]
pub enum Block {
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
pub fn classify_result(lines: &[String]) -> Option<(String, String, bool)> {
    // 先在「段落内单行」上试匹配：命令输出常把 `$ 命令`、空行、结论放在同一段落，
    // 整段匹配会因为行数超限或开头是 `$ cmd` 而漏掉结论。
    // 实测：`$ npm test` + `✓ 12 passing` 同段时，`✓ 12 passing` 不会被识别为成果。
    if lines.len() > 1 {
        for line in lines {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(found) = classify_result(&[trimmed.to_string()]) {
                return Some(found);
            }
        }
    }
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
    // 其他生态的常见结论行。此前只认 Rust 与本项目自己的输出，
    // 实测 pytest / go test / jest / tsc / gradle 全部识别不到（成果 0 条）。
    // 匹配都用较精确的短语，避免把普通文本误判成成果。
    const PASS_PATTERNS: &[(&str, &str)] = &[
        ("passed in", "测试通过"),          // pytest: 3 passed in 0.12s
        ("passed, ", "测试通过"),           // jest: Tests: 12 passed, 12 total
        ("passing", "测试通过"),            // mocha: 12 passing
        ("Found 0 errors", "类型检查通过"), // tsc
        ("BUILD SUCCESS", "构建成功"),      // maven / gradle
        ("ok  \t", "构建成功"),             // go: ok  \tgithub.com/x/y
    ];
    for (pat, title) in PASS_PATTERNS {
        if joined.contains(pat) {
            return Some(((*title).to_string(), joined, true));
        }
    }
    // go 工具链成功行：以 `ok ` 开头且后面跟包路径（不匹配普通英文里的 "ok"）
    if joined.starts_with("ok ") || joined.contains("\nok ") {
        let after = joined.split("ok ").nth(1).unwrap_or("");
        if after.contains('/') || after.contains('.') {
            return Some(("构建成功".into(), joined, true));
        }
    }
    const FAIL_PATTERNS: &[(&str, &str)] = &[
        ("BUILD FAILURE", "构建失败"),
        ("problems (", "检查未通过"), // eslint: ✖ 2 problems (1 error, 1 warning)
        ("\nfailed", "测试失败"),     // pytest: 1 failed, 2 passed
        ("FATAL", "执行失败"),
    ];
    for (pat, title) in FAIL_PATTERNS {
        if joined.contains(pat) {
            return Some(((*title).to_string(), joined, false));
        }
    }
    if joined.starts_with("FAIL\t") || joined.contains("\nFAIL\t") {
        return Some(("测试失败".into(), joined, false)); // go test: FAIL\tpkg
    }
    // Rust 编译器几乎总是输出 `error[E0599]: …` 这种带错误码的形式，
    // 只匹配 `error:` 会把绝大多数编译错误漏掉（实测：cargo build 失败未被识别为成果）。
    if (joined.contains("error:") || joined.contains("error[")) && joined.len() < 160 {
        return Some(("执行失败".into(), joined, false));
    }
    None
}

/// 把终端屏幕文本解析成对话块（纯文本启发式，不依赖具体 agent）。
pub fn parse_blocks(text: &str) -> Vec<Block> {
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

/// 块的纯文本（用于搜索/过滤）。
pub fn block_text(block: &Block) -> String {
    match block {
        Block::Agent { lines, .. } => lines.join("\n"),
        Block::User { lines } => lines.join("\n"),
        Block::Command { cmd, output, .. } => format!("{cmd}\n{}", output.join("\n")),
        Block::Result { title, detail, .. } => format!("{title}\n{detail}"),
    }
}

/// 关键词匹配（大小写不敏感，空查询匹配全部）。
pub fn block_matches(block: &Block, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return true;
    }
    block_text(block).to_lowercase().contains(&query)
}

/// 从对话块中汇总「成果」清单（用于右侧成果面板）。
/// 相对时间文案（**统一入口**）：`12s` / `5m` / `3h` / `2d`。
///
/// 这个函数曾在 desktop 与 tui 各有一份**逐字相同**的实现。
/// 眼下没分叉，但和字节格式化（v0.9.101）是同一类风险：
/// 只要未来某次只改一边，两端就会显示不同的「多久以前」。
pub fn age_label(created_ms: u64) -> String {
    if created_ms == 0 {
        return String::new();
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    if now <= created_ms {
        return "now".to_string();
    }
    let secs = (now - created_ms) / 1000;
    match secs {
        0..=59 => format!("{secs}s"),
        60..=3599 => format!("{}m", secs / 60),
        3600..=86399 => format!("{}h", secs / 3600),
        _ => format!("{}d", secs / 86400),
    }
}

/// 字节数 → 人类可读（**统一入口**）。
///
/// 这个量曾在三处各实现一遍，单位与上限都不同：
/// - desktop: `KB/MB/GB`（十进制单位名）
/// - tui:     `KiB/MiB`，**只到 MiB** —— 20 GB 显示成 `20480.0 MiB`
/// - wasm:    同 tui
///
/// 统一后：二进制单位（KiB/MiB/GiB/TiB），四种量级都覆盖，三端显示一致。
pub fn human_bytes(bytes: u64) -> String {
    const K: f64 = 1024.0;
    let b = bytes as f64;
    if b >= K * K * K * K {
        format!("{:.1} TiB", b / (K * K * K * K))
    } else if b >= K * K * K {
        format!("{:.1} GiB", b / (K * K * K))
    } else if b >= K * K {
        format!("{:.1} MiB", b / (K * K))
    } else if b >= K {
        format!("{:.1} KiB", b / K)
    } else {
        format!("{bytes} B")
    }
}

/// 会话状态文案（**统一入口**）。
///
/// 同一个量曾在 6 处各自拼装，其中 daemon 的两处漏了 `interrupted` 分支 ——
/// 于是同一个「daemon 重启后待恢复」的会话，在导出报告里被写成「运行中」，
/// 在桌面/TUI 状态栏却写「可恢复」。用户看到两个互相矛盾的状态。
pub fn session_state_label(exit_code: Option<i32>, interrupted: bool) -> String {
    match exit_code {
        Some(code) => format!("已退出（code={code}）"),
        None if interrupted => "可恢复（daemon 重启过）".to_string(),
        None => "运行中".to_string(),
    }
}

/// 从会话说 tail 文本里提取成果（**统一入口**）。
///
/// 为什么必须统一：成果有三处消费方 —— 导出、搜索、侧栏徽章计数。
/// 三处各自实现过一遍，于是同一个缺陷（只扫 40 行终端屏幕）分别发作了三次：
/// v0.9.97 导出只出 10 条、v0.9.98 搜索只报 39 处、v0.9.99 徽章数字偏小。
/// 收敛成一个函数，"改对一处"就等于"三处都对"。
///
/// 做法：屏幕还原（负责被光标控制序列打散的排版）+ 原始文本（补回滚出屏幕的部分），
/// 按 `title + detail` 去重合并。
pub fn results_from_tail(tail: &str) -> Vec<(usize, String, bool)> {
    let mut emulator = chorus_term::Emulator::new(40, 200);
    let _ = emulator.feed(tail.as_bytes());
    let mut blocks = parse_blocks(&emulator.screen_text());
    let mut seen: std::collections::HashSet<String> = blocks
        .iter()
        .filter_map(|b| match b {
            Block::Result { title, detail, .. } => Some(format!("{title}\u{1}{detail}")),
            _ => None,
        })
        .collect();
    for block in parse_blocks(tail) {
        if let Block::Result {
            ref title,
            ref detail,
            ..
        } = block
        {
            let key = format!("{title}\u{1}{detail}");
            if seen.insert(key) {
                blocks.push(block);
            }
        }
    }
    collect_results(&blocks)
}

pub fn collect_results(blocks: &[Block]) -> Vec<(usize, String, bool)> {
    blocks
        .iter()
        .enumerate()
        .filter_map(|(index, block)| match block {
            Block::Result { title, ok, .. } => Some((index, title.clone(), *ok)),
            _ => None,
        })
        .collect()
}

/// Unix 秒 → `YYYY-MM-DD HH:MM:SS UTC`（不引入 chrono，按 civil-from-days 算法）。
pub fn format_timestamp(unix_seconds: u64) -> String {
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

/// 导出的会话元信息（各壳共用的中性结构）。
pub struct SessionMeta<'a> {
    /// 会话 id。
    pub id: &'a str,
    /// agent 标识（空表示 shell）。
    pub agent: &'a str,
    /// 工作区路径。
    pub workspace: &'a str,
    /// 状态描述（如「运行中」「已退出（code=0）」）。
    pub state: &'a str,
}

/// 生成「本次会话产出了什么」的 Markdown 摘要（成果 + 命令清单）。
pub fn results_markdown(session: &SessionMeta<'_>, blocks: &[Block], generated_at: &str) -> String {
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
            session.agent
        }
    ));
    out.push_str(&format!("- 工作区: `{}`\n", session.workspace));
    out.push_str(&format!("- 生成时间: {generated_at}\n"));
    out.push_str(&format!("- 状态: {}\n\n", session.state));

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

/// HTML 转义（内容来自终端输出，必须防注入）。
pub fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

/// 生成自包含的会话成果 HTML（可直接分享/打开，无外部依赖）。
pub fn results_html(session: &SessionMeta<'_>, blocks: &[Block], generated_at: &str) -> String {
    let results = collect_results(blocks);
    let mut out = String::new();
    out.push_str("<!doctype html>\n<html lang=\"zh\"><head><meta charset=\"utf-8\">\n");
    out.push_str("<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n");
    out.push_str(&format!(
        "<title>Chorus 会话成果 · {}</title>\n",
        escape_html(session.id)
    ));
    out.push_str(
        "<style>\
:root{color-scheme:light dark}\
body{font-family:-apple-system,system-ui,sans-serif;max-width:920px;margin:24px auto;padding:0 16px;line-height:1.55;color:#1b1f24;background:#fff}\
h1{font-size:20px}h2{font-size:15px;margin-top:28px;border-bottom:1px solid #e3e6ea;padding-bottom:4px}\
.meta{font-size:12px;color:#666;display:grid;grid-template-columns:repeat(auto-fit,minmax(220px,1fr));gap:4px 16px;margin:12px 0 20px}\
.meta b{color:#333;font-weight:600}\
.results li{margin:2px 0}.ok{color:#1e7a34}.err{color:#b3261e}\
.block{margin:10px 0;padding:8px 10px;border-radius:8px;background:#f6f8fa;white-space:pre-wrap;word-break:break-word}\
.block.user{background:#eaf2ff}.block.cmd{background:#0d1117;color:#d6dde6;font-family:Menlo,monospace;font-size:12px}\
.block.result{border-left:3px solid #1e7a34}.block.result.bad{border-left-color:#b3261e}\
.findings{font-size:12px;color:#666}\
@media (prefers-color-scheme:dark){body{background:#0e1116;color:#d6dde6}.meta{color:#8b949e}.meta b{color:#c9d1d9}\
h2{border-color:#30363d}.block{background:#161b22}.block.user{background:#1c2634}.block.cmd{background:#0b0e13}}\
</style></head><body>\n",
    );
    out.push_str("<h1>Chorus 会话成果</h1>\n");
    out.push_str("<div class=\"meta\">");
    out.push_str(&format!(
        "<div><b>会话</b> <code>{}</code></div>",
        escape_html(session.id)
    ));
    out.push_str(&format!(
        "<div><b>agent</b> {}</div>",
        escape_html(if session.agent.is_empty() {
            "shell"
        } else {
            session.agent
        })
    ));
    out.push_str(&format!(
        "<div><b>工作区</b> <code>{}</code></div>",
        escape_html(session.workspace)
    ));
    out.push_str(&format!(
        "<div><b>状态</b> {}</div>",
        escape_html(session.state)
    ));
    out.push_str(&format!(
        "<div><b>生成时间</b> {}</div>",
        escape_html(generated_at)
    ));
    out.push_str("</div>\n");

    out.push_str(&format!("<h2>成果（{}）</h2>\n", results.len()));
    if results.is_empty() {
        out.push_str("<p class=\"findings\">本次会话还没有可识别的成果（测试/构建/文档检查完成后会自动汇总）。</p>\n");
    } else {
        out.push_str("<ul class=\"results\">\n");
        for (_, title, ok) in &results {
            let (class, icon) = if *ok { ("ok", "✓") } else { ("err", "✗") };
            out.push_str(&format!(
                "<li class=\"{class}\">{icon} {}</li>\n",
                escape_html(title)
            ));
        }
        out.push_str("</ul>\n");
    }

    out.push_str("<h2>对话与命令</h2>\n");
    for block in blocks {
        match block {
            Block::User { lines } => {
                out.push_str("<div class=\"block user\">");
                out.push_str(&escape_html(&lines.join("\n")));
                out.push_str("</div>\n");
            }
            Block::Agent { lines, .. } => {
                let text = lines.join("\n");
                if text.trim().is_empty() {
                    continue;
                }
                out.push_str(&format!(
                    "<div class=\"block\">{}</div>\n",
                    escape_html(&text)
                ));
            }
            Block::Command { cmd, output, ok } => {
                let status = match ok {
                    Some(true) => "成功",
                    Some(false) => "失败",
                    None => "已完成",
                };
                out.push_str(&format!(
                    "<div class=\"block cmd\">$ {}{} · {} 行输出</div>\n",
                    escape_html(cmd),
                    if output.is_empty() {
                        String::new()
                    } else {
                        format!("\n{}", escape_html(&output.join("\n")))
                    },
                    output.len()
                ));
                out.push_str(&format!(
                    "<div class=\"findings\">命令状态: {status}</div>\n"
                ));
            }
            Block::Result { title, detail, ok } => {
                out.push_str(&format!(
                    "<div class=\"block result{}\">{} {}</div>\n",
                    if *ok { "" } else { " bad" },
                    if *ok { "✓" } else { "✗" },
                    escape_html(title)
                ));
                if !detail.trim().is_empty() {
                    out.push_str(&format!(
                        "<div class=\"findings\">{}</div>\n",
                        escape_html(detail.trim())
                    ));
                }
            }
        }
    }
    out.push_str("<p class=\"findings\">由 Chorus 生成（自包含 HTML，可离线打开）。</p>\n");
    out.push_str("</body></html>\n");
    out
}

#[cfg(test)]
mod tests {
    use super::{Block, SessionMeta, classify_result, escape_html, parse_blocks, results_html};

    #[test]
    fn escape_html_neutralizes_markup() {
        assert_eq!(
            escape_html("<script>alert('x')</script> & \"q\""),
            "&lt;script&gt;alert(&#39;x&#39;)&lt;/script&gt; &amp; &quot;q&quot;"
        );
    }

    #[test]
    fn results_html_escapes_blocks() {
        let blocks = vec![
            Block::Agent {
                lines: vec!["看这个 <b>标记</b>".into()],
                success: false,
            },
            Block::Result {
                title: "测试通过".into(),
                detail: "<img src=x>".into(),
                ok: true,
            },
        ];
        let meta = SessionMeta {
            id: "01JTEST",
            agent: "claude-code",
            workspace: "/tmp/ws",
            state: "运行中",
        };
        let html = results_html(&meta, &blocks, "2026-01-01 00:00:00 UTC");
        assert!(html.starts_with("<!doctype html>"));
        assert!(html.contains("01JTEST"));
        assert!(html.contains("&lt;b&gt;标记&lt;/b&gt;"), "应转义标签");
        assert!(html.contains("&lt;img src=x&gt;"), "detail 也应转义");
        assert!(html.contains("✓ 测试通过"));
        assert!(!html.contains("<b>标记</b>"));
    }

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
        let row = super::SessionMeta {
            id: "s123",
            agent: "claude",
            workspace: "/tmp/project",
            state: "运行中",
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
        let row = super::SessionMeta {
            id: "s-empty",
            agent: "",
            workspace: "/tmp",
            state: "已退出（code=0）",
        };
        let md = super::results_markdown(&row, &[], "unix:1");
        assert!(md.contains("## 成果（0）"), "{md}");
        assert!(md.contains("_本次会话还没有可识别的成果"), "{md}");
        assert!(md.contains("已退出（code=0）"), "{md}");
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

    /// Rust 编译错误几乎都带错误码（`error[E0599]:`），只匹配 `error:` 会全漏。
    #[test]
    fn rust_error_code_is_recognised() {
        let r = classify_result(&["error[E0599]: no method named `foo`".to_string()]);
        assert!(r.is_some(), "带错误码的编译错误必须被识别为成果");
        assert!(!r.unwrap().2, "应当是失败成果");
    }

    /// 纯 `error:` 形式仍然识别（回归保护）。
    #[test]
    fn plain_error_is_still_recognised() {
        let r = classify_result(&["error: missing toolchain".to_string()]);
        assert!(r.is_some());
    }
    /// 其他生态的常见结论行必须能被识别（此前只认 Rust，实测成果为 0 条）。
    #[test]
    fn other_ecosystems_are_recognised() {
        let cases: &[(&str, bool)] = &[
            ("===== 3 passed in 0.12s =====", true),    // pytest
            ("Tests:       12 passed, 12 total", true), // jest
            ("12 passing", true),                       // mocha
            ("Found 0 errors.", true),                  // tsc
            ("BUILD SUCCESS", true),                    // maven/gradle
            ("ok  github.com/x/y 0.01s", true),         // go test
            ("BUILD FAILURE", false),
            ("✖ 2 problems (1 error, 1 warning)", false), // eslint
            ("FAIL\tgithub.com/x/y", false),              // go test 失败
        ];
        for (line, want_ok) in cases {
            let got = classify_result(&[(*line).to_string()]);
            assert!(got.is_some(), "未识别: {line}");
            assert_eq!(got.unwrap().2, *want_ok, "判定方向错: {line}");
        }
    }

    /// 普通英文里的 ok / passed 不能被误判成成果。
    #[test]
    fn plain_prose_is_not_a_result() {
        assert!(classify_result(&["looks ok to me".to_string()]).is_none());
        assert!(classify_result(&["I passed by the store".to_string()]).is_none());
    }
    /// 字节格式化必须覆盖全部量级，且三端一致（此前 tui/wasm 只到 MiB，
    /// 20 GB 会显示成 `20480.0 MiB`）。
    #[test]
    fn human_bytes_covers_all_magnitudes() {
        assert_eq!(super::human_bytes(512), "512 B");
        assert_eq!(super::human_bytes(1536), "1.5 KiB");
        assert_eq!(super::human_bytes(2 * 1024 * 1024), "2.0 MiB");
        assert_eq!(super::human_bytes(5 * 1024 * 1024 * 1024), "5.0 GiB");
        assert_eq!(super::human_bytes(3 * 1024u64.pow(4)), "3.0 TiB");
        // 20 GB 必须是可读的 GiB，不是 20480.0 MiB
        assert_eq!(super::human_bytes(20 * 1024 * 1024 * 1024), "20.0 GiB");
    }
    /// 相对时间文案现在由 core 统一提供（此前 desktop 与 tui 各有一份副本）。
    #[test]
    fn age_label_is_shared_across_shells() {
        // 0 表示「未知创建时间」，不显示
        assert_eq!(super::age_label(0), "");
        // 未来时间归一成 now
        let future = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64
            + 60_000;
        assert_eq!(super::age_label(future), "now");
        // 三分钟前 → 3m
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        assert_eq!(super::age_label(now - 3 * 60 * 1000), "3m");
        assert_eq!(super::age_label(now - 2 * 3600 * 1000), "2h");
        assert_eq!(super::age_label(now - 2 * 24 * 3600 * 1000), "2d");
    }
}
