//! TUI 状态与渲染（与终端后端解耦，便于用 `TestBackend` 做快照测试）。

use chorus_client::{DaemonClient, SessionRow};
use chorus_plugins_official::agents::{AgentAdapter, ClaudeCode};
use chorus_proto::{Event, EventRecord};
use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout},
    style::{Color, Modifier, Style},
    text::{Line, Text},
    widgets::{Block, Borders, List, ListItem, Paragraph, Wrap},
};

/// 输出保留上限（字节），避免长会话吃满内存。
const MAX_OUTPUT: usize = 64 * 1024;

/// TUI 应用状态。
pub struct App {
    /// daemon socket 展示串。
    pub socket: String,
    /// 会话列表。
    pub sessions: Vec<SessionRow>,
    /// 当前选中会话下标。
    pub selected: usize,
    /// 当前会话 id（用于订阅）。
    pub active: Option<String>,
    /// 输出缓冲（lossy UTF-8）。
    pub output: Vec<u8>,
    /// 状态栏消息。
    pub status: String,
    /// 是否处于输入模式。
    pub input_mode: bool,
    /// 是否需要用户注意（检测到 agent 的信任/登录提示）。
    pub needs_attention: bool,
    /// 输入缓冲。
    pub input: String,
    /// 是否仍在运行（收到退出事件后置 false）。
    pub running: bool,
}

impl App {
    /// 新建应用状态。
    pub fn new(socket: String, sessions: Vec<SessionRow>, selected: usize) -> Self {
        let active = sessions.get(selected).map(|s| s.id.clone());
        Self {
            socket,
            sessions,
            selected,
            active,
            output: Vec::new(),
            status: "q 退出 · i 输入 · n 演示会话 · c Claude 会话 · j/k 切换".into(),
            input_mode: false,
            needs_attention: false,
            input: String::new(),
            running: true,
        }
    }

    /// 追加事件。
    pub fn apply(&mut self, record: &EventRecord) {
        match &record.event {
            Event::PtyChunk { data, .. } => {
                self.output.extend_from_slice(data);
                if self.output.len() > MAX_OUTPUT {
                    let cut = self.output.len() - MAX_OUTPUT;
                    self.output.drain(..cut);
                }
                // 交互式 agent CLI 的前置提示（信任目录 / 登录）
                if let Some(hint) = detect_prompt_hint(&String::from_utf8_lossy(data)) {
                    self.status = hint;
                    self.needs_attention = true;
                }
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
    }

    /// 当前输出文本（lossy）。
    pub fn output_text(&self) -> String {
        String::from_utf8_lossy(&self.output).into_owned()
    }

    /// 用户回话（发送输入）后清除「需要关注」状态。
    pub fn clear_attention(&mut self) {
        self.needs_attention = false;
    }

    /// 清空输出缓冲（切换会话时用）。
    pub fn clear_output(&mut self) {
        self.output.clear();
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

    /// 进入输入模式。
    pub fn begin_input(&mut self) {
        self.input_mode = true;
        self.input.clear();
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
            format!("· {} sessions ", self.sessions.len()).into(),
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
            .sessions
            .iter()
            .map(|s| {
                let state = match s.exit_code {
                    Some(code) => format!("exit={code}"),
                    None => "running".to_string(),
                };
                ListItem::new(vec![
                    Line::from(s.id.clone()),
                    Line::from(format!("  {} · {state}", s.agent)),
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

        let output = Paragraph::new(Text::from(self.output_text()))
            .block(Block::default().borders(Borders::ALL).title("Output"))
            .wrap(Wrap { trim: false });
        frame.render_widget(output, body[1]);

        let footer = if self.input_mode {
            format!("> {}_", self.input)
        } else {
            self.status.clone()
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

/// 识别交互式 CLI 的前置提示（中英文），返回给用户的操作提示。
fn detect_prompt_hint(text: &str) -> Option<String> {
    let lower = text.to_lowercase();
    let trust = lower.contains("trust this folder")
        || lower.contains("do you trust")
        || lower.contains("quick safety check");
    if trust {
        return Some("agent 在询问是否信任目录：按 i 输入回答后回车（如 1/2 或 y）".into());
    }
    let login = lower.contains("log in")
        || lower.contains("sign in")
        || lower.contains("select login method")
        || lower.contains("authenticate");
    if login {
        return Some("agent 需要登录：按 i 输入后回车，或先在该终端完成登录".into());
    }
    None
}

trait Bold {
    fn bold(self) -> ratatui::text::Span<'static>;
}

impl Bold for &'static str {
    fn bold(self) -> ratatui::text::Span<'static> {
        ratatui::text::Span::styled(self, Style::default().add_modifier(Modifier::BOLD))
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
