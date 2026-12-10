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

/// 统一深色主题（与 Web/TUI 的暗色基调一致，强调色用于选中与操作）。
mod theme {
    /// 主背景。
    pub const BG: u32 = 0x0b0f14;
    /// 面板背景（侧栏/头部/底部）。
    pub const PANEL: u32 = 0x11161d;
    /// 主文本。
    pub const TEXT: u32 = 0xdfe6ee;
    /// 次要文本。
    pub const MUTED: u32 = 0x8a97a6;
    /// 边框。
    pub const BORDER: u32 = 0x223040;
    /// 强调色（选中/品牌）。
    pub const ACCENT: u32 = 0x4da3ff;
    /// 选中行背景。
    pub const SELECTED: u32 = 0x17273a;
    /// 运行中状态色。
    pub const RUNNING: u32 = 0x3ddc84;
    /// 已退出状态色。
    pub const EXITED: u32 = 0x6b7785;
    /// 中断（可恢复）状态色。
    pub const INTERRUPTED: u32 = 0xf0b429;
    /// 危险操作色。
    pub const DANGER: u32 = 0xff6b6b;
    /// 审批横幅背景。
    pub const APPROVAL_BG: u32 = 0x3a2320;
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
        rows.push(serde_json::json!({
            "id": row.id,
            "agent": row.agent,
            "state": state_of(row),
            "interrupted": row.interrupted,
            "output_lines": tail.lines().count(),
            "last_line": last_line,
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
                                            subscription = Some(Subscription {
                                                session: id.clone(),
                                                rx: event_rx,
                                            });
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
    output_lines: Vec<String>,
    active: Option<String>,
    approval: Option<String>,
    daemon: Option<String>,
    input: String,
    status: String,
}

fn short_id(id: &str) -> String {
    if id.len() > 12 {
        format!("…{}", &id[id.len() - 10..])
    } else {
        id.to_string()
    }
}

fn state_style(row: &SessionRow) -> (&'static str, u32) {
    match row.exit_code {
        Some(_) => ("exited", theme::EXITED),
        None if row.interrupted => ("interrupted", theme::INTERRUPTED),
        None => ("running", theme::RUNNING),
    }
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
            self.output_lines = snapshot.output.lines().map(str::to_string).collect();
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
        if let Some(row) = self.sessions.get(self.selected) {
            self.status = format!("已选择 {}", short_id(&row.id));
        }
    }

    fn select_index(&mut self, index: usize) {
        if index < self.sessions.len() {
            self.selected = index;
            if let Some(row) = self.sessions.get(index) {
                self.status = format!("已选择 {}", short_id(&row.id));
            }
        }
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
        self.status = format!("已发送 {} 字节", text.len());
    }

    fn handle_key(&mut self, event: &gpui::KeyDownEvent, cx: &mut gpui::Context<Self>) {
        let key = event.keystroke.key.clone();
        let ch = event.keystroke.key_char.clone();
        match key.as_str() {
            "j" | "down" => self.select(1),
            "k" | "up" => self.select(-1),
            "r" => self.refresh(),
            "enter" => self.send(),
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

        // 每 200ms 拉取后台结果（快照 + 实时事件）
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(200))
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

        let rows = self
            .sessions
            .iter()
            .enumerate()
            .map(|(index, row)| {
                let selected = index == self.selected;
                let (state_label, state_color) = state_style(row);
                div()
                    .id(("session", index))
                    .mb_1()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .when(selected, |this| {
                        this.bg(c(theme::SELECTED))
                            .border_1()
                            .border_color(c(theme::ACCENT))
                    })
                    .when(!selected, |this| this.border_1().border_color(c(0x11161d)))
                    .when(!selected, |this| this.hover(|style| style.bg(c(0x151f2b))))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _event, _window, cx| {
                        this.select_index(index);
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_sm()
                                    .font_family("Menlo")
                                    .child(short_id(&row.id)),
                            )
                            .child(
                                div()
                                    .px_2()
                                    .rounded_full()
                                    .bg(c(state_color))
                                    .text_color(c(theme::BG))
                                    .text_xs()
                                    .child(state_label),
                            ),
                    )
                    .child(div().mt_1().text_xs().text_color(c(theme::MUTED)).child(
                        if row.agent.is_empty() {
                            "未命名 agent".to_string()
                        } else {
                            row.agent.clone()
                        },
                    ))
            })
            .collect::<Vec<_>>();

        let output = self
            .output_lines
            .iter()
            .map(|line| {
                div()
                    .font_family("Menlo")
                    .text_sm()
                    .line_height(px(18.))
                    .child(if line.is_empty() {
                        " ".to_string()
                    } else {
                        line.clone()
                    })
            })
            .collect::<Vec<_>>();

        let active_title = self
            .active
            .as_ref()
            .map(|id| short_id(id))
            .unwrap_or_else(|| "未选择会话".into());
        let active_state = self
            .sessions
            .get(self.selected)
            .map(|row| state_style(row).0)
            .unwrap_or("idle");
        let header_status = self
            .daemon
            .clone()
            .unwrap_or_else(|| "daemon 未连接".into());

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
            // 头部
            .child(
                div()
                    .h(px(52.))
                    .px_4()
                    .flex()
                    .items_center()
                    .justify_between()
                    .bg(c(theme::PANEL))
                    .border_b_1()
                    .border_color(c(theme::BORDER))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .px_2()
                                    .py_1()
                                    .rounded_md()
                                    .bg(c(theme::ACCENT))
                                    .text_color(c(theme::BG))
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .child("Chorus"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(c(theme::MUTED))
                                    .child(header_status),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .px_3()
                                    .py_1()
                                    .rounded_md()
                                    .id("refresh-button")
                                    .bg(c(theme::SELECTED))
                                    .hover(|style| style.bg(c(theme::BORDER)))
                                    .text_xs()
                                    .cursor_pointer()
                                    .on_click(move |_event, _window, cx| {
                                        refresh_view
                                            .update(cx, |state, cx| {
                                                state.refresh();
                                                cx.notify();
                                            })
                                            .ok();
                                    })
                                    .child("刷新 r"),
                            )
                            .child(
                                div()
                                    .px_3()
                                    .py_1()
                                    .rounded_md()
                                    .id("create-button")
                                    .bg(c(theme::SELECTED))
                                    .hover(|style| style.bg(c(theme::BORDER)))
                                    .text_xs()
                                    .cursor_pointer()
                                    .on_click(move |_event, _window, cx| {
                                        create_view
                                            .update(cx, |state, cx| {
                                                state.create_session();
                                                cx.notify();
                                            })
                                            .ok();
                                    })
                                    .child("新建 +"),
                            )
                            .child(
                                div()
                                    .px_3()
                                    .py_1()
                                    .rounded_md()
                                    .id("quit-button")
                                    .bg(c(theme::SELECTED))
                                    .hover(|style| style.bg(c(theme::BORDER)))
                                    .text_xs()
                                    .cursor_pointer()
                                    .on_click(move |_event, _window, cx| {
                                        quit_view.update(cx, |_state, cx| cx.quit()).ok();
                                    })
                                    .child("退出 q"),
                            ),
                    ),
            )
            // 主体：侧栏 + 终端
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_row()
                    .overflow_hidden()
                    .child(
                        div()
                            .w(px(300.))
                            .h_full()
                            .flex()
                            .flex_col()
                            .bg(c(theme::PANEL))
                            .border_r_1()
                            .border_color(c(theme::BORDER))
                            .child(
                                div()
                                    .px_4()
                                    .py_3()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(c(theme::MUTED))
                                            .child(format!("会话 · {}", self.sessions.len())),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(c(theme::MUTED))
                                            .child("j/k 选择"),
                                    ),
                            )
                            .child(div().flex_1().overflow_hidden().px_2().children(rows)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .h_full()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .px_4()
                                    .py_2()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .bg(c(theme::PANEL))
                                    .border_b_1()
                                    .border_color(c(theme::BORDER))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .font_family("Menlo")
                                                    .child(active_title),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(c(theme::MUTED))
                                                    .child(active_state),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(c(theme::MUTED))
                                            .child("实时输出 · Enter 发送"),
                                    ),
                            )
                            .child(if let Some(approval) = &self.approval {
                                div()
                                    .mx_4()
                                    .mt_3()
                                    .px_3()
                                    .py_2()
                                    .rounded_md()
                                    .bg(c(theme::APPROVAL_BG))
                                    .border_1()
                                    .border_color(c(theme::DANGER))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(div().text_xs().child(format!("审批请求 · {approval}")))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .px_3()
                                                    .py_1()
                                                    .rounded_md()
                                                    .id("approve-button")
                                                    .bg(c(theme::RUNNING))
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
                                                    .px_3()
                                                    .py_1()
                                                    .rounded_md()
                                                    .id("deny-button")
                                                    .bg(c(theme::DANGER))
                                                    .text_color(c(theme::BG))
                                                    .text_xs()
                                                    .cursor_pointer()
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
                            .child(
                                div()
                                    .flex_1()
                                    .overflow_hidden()
                                    .px_4()
                                    .py_3()
                                    .flex()
                                    .flex_col()
                                    .child(if self.output_lines.is_empty() {
                                        div().text_sm().text_color(c(theme::MUTED)).child(
                                            if self.sessions.is_empty() {
                                                "还没有会话 · 点右上角「新建 +」或按 q 退出"
                                            } else {
                                                "该会话暂无输出 · 键入内容后 Enter 发送"
                                            },
                                        )
                                    } else {
                                        div()
                                    })
                                    .children(output),
                            )
                            .child(
                                div()
                                    .px_4()
                                    .py_3()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .bg(c(theme::PANEL))
                                    .border_t_1()
                                    .border_color(c(theme::BORDER))
                                    .child(div().text_sm().text_color(c(theme::ACCENT)).child("›"))
                                    .child(div().flex_1().text_sm().font_family("Menlo").child(
                                        if self.input.is_empty() {
                                            "输入内容后按 Enter 发送".to_string()
                                        } else {
                                            format!("{}▌", self.input)
                                        },
                                    ))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(c(theme::MUTED))
                                            .child("Enter 发送"),
                                    ),
                            ),
                    ),
            )
            // 底部状态栏
            .child(
                div()
                    .h(px(30.))
                    .px_4()
                    .flex()
                    .items_center()
                    .justify_between()
                    .bg(c(theme::PANEL))
                    .border_t_1()
                    .border_color(c(theme::BORDER))
                    .child(div().text_xs().text_color(c(theme::MUTED)).child(
                        "j/k 或 ↑/↓ 选择 · 键入输入 · Enter 发送 · y/n 审批 · r 刷新 · q 退出",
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
    let initial = fetch(&options, None)?;
    let shared = Arc::new(Mutex::new(None::<Snapshot>));
    let demo = options.demo;
    let demo_reconnect = options.demo_reconnect;
    let demo_options = Options {
        socket: options.socket.clone(),
        tcp: options.tcp.clone(),
        token: options.token.clone(),
        probe: false,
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
        output_lines: initial.output.lines().map(str::to_string).collect(),
        active: initial.active,
        approval: initial.approval,
        daemon: initial.daemon,
        input: String::new(),
        status: "j/k 切换 · 输入后 Enter 发送 · r 刷新 · q 退出".into(),
    };
    let started = std::time::Instant::now();
    gpui::Application::new().run(move |cx: &mut gpui::App| {
        let bounds = gpui::Bounds::centered(None, gpui::size(gpui::px(1200.), gpui::px(760.)), cx);
        cx.open_window(
            gpui::WindowOptions {
                window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                titlebar: Some(gpui::TitlebarOptions {
                    title: Some("Chorus".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |_, cx| cx.new(|_| desktop),
        )
        .expect("open_window");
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
                    text: "desk-demo\n".into(),
                });
                // 不做 refresh：回显必须经实时订阅路径到达
                let deadline = sent + Duration::from_secs(3);
                let mut contains = false;
                while std::time::Instant::now() < deadline {
                    contains = shared
                        .lock()
                        .ok()
                        .and_then(|slot| {
                            slot.as_ref()
                                .map(|snapshot| snapshot.output.contains("desk-demo"))
                        })
                        .unwrap_or(false);
                    if contains {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                let elapsed = sent.elapsed().as_millis();
                println!("desktop: demo live echo={contains} latency={elapsed}ms");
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
    let result = if options.probe {
        probe(&options)
    } else {
        run_gui(options)
    };
    if let Err(err) = result {
        eprintln!("chorus-desktop failed: {err}");
        std::process::exit(1);
    }
}
