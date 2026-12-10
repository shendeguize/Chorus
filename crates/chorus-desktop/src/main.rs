//! GPUI 桌面壳（MVP）：连接 daemon，展示会话列表与所选会话的终端输出。
//!
//! 用法：
//! - `chorus-desktop --socket <path> [--probe]`：`--probe` 无窗口，打印会话快照 JSON（可进 CI）
//! - `chorus-desktop --socket <path> [--tail-bytes N] [--auto-quit-ms N]`：打开窗口，自选首个会话
//!
//! 说明：MVP 阶段窗口为一次性快照（启动时抓取），刷新将在后续迭代加入按键交互。

use std::path::PathBuf;
use std::time::Duration;

use chorus_client::{DaemonClient, SessionRow};
use chorus_term::Emulator;
use gpui::AppContext as _;

const DEFAULT_TAIL_BYTES: usize = 8 * 1024;

struct Options {
    socket: PathBuf,
    tcp: Option<String>,
    token: Option<String>,
    probe: bool,
    tail_bytes: usize,
    auto_quit_ms: u64,
}

fn parse_args() -> Options {
    let mut options = Options {
        socket: PathBuf::from("/tmp/chorus.sock"),
        tcp: None,
        token: None,
        probe: false,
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
            "--tcp" => {
                options.tcp = Some(args.next().expect("--tcp 需要参数"));
            }
            "--token" => options.token = args.next(),
            "--probe" => options.probe = true,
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

/// 用终端仿真器把原始 PTY 尾部转成可读屏幕文本（去除 ANSI 控制码）。
fn render_tail(raw: &str) -> String {
    let mut emulator = Emulator::new(40, 160);
    let _ = emulator.feed(raw.as_bytes());
    emulator.screen_text()
}

fn fetch_snapshot(options: &Options) -> std::io::Result<(Vec<SessionRow>, String, Option<String>)> {
    let mut client = connect(options)?;
    let sessions = client.list()?;
    let active = sessions
        .iter()
        .find(|row| row.exit_code.is_none() && !row.interrupted)
        .or_else(|| sessions.first())
        .map(|row| row.id.clone());
    let output = match &active {
        Some(id) => {
            let snapshot = client.snapshot(id, options.tail_bytes)?;
            render_tail(snapshot["tail"].as_str().unwrap_or_default())
        }
        None => String::new(),
    };
    Ok((sessions, output, active))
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
            "socket": if options.tcp.is_some() { serde_json::Value::Null } else { serde_json::json!(options.socket.display().to_string()) },
            "sessions": rows,
        }))?
    );
    Ok(())
}

#[derive(Clone)]
struct SessionLine {
    title: String,
    detail: String,
    state: String,
}

struct Desktop {
    sessions: Vec<SessionLine>,
    output_lines: Vec<String>,
    active: Option<String>,
}

impl gpui::Render for Desktop {
    fn render(
        &mut self,
        _window: &mut gpui::Window,
        _cx: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        use gpui::{div, prelude::*, px};
        let list = self
            .sessions
            .iter()
            .map(|line| {
                div().px_3().py_1().child(format!(
                    "{}  ·  {}  ·  {}",
                    line.title, line.detail, line.state
                ))
            })
            .collect::<Vec<_>>();
        let output = self
            .output_lines
            .iter()
            .map(|line| div().px_3().child(line.clone()))
            .collect::<Vec<_>>();
        div()
            .flex()
            .flex_row()
            .size_full()
            .bg(gpui::rgb(0x001018))
            .text_color(gpui::rgb(0xd0d0d0))
            .child(
                div()
                    .w(px(320.))
                    .h_full()
                    .border_r_1()
                    .border_color(gpui::rgb(0x203040))
                    .child(div().px_3().py_2().child(format!(
                        "Chorus 桌面 · {} 个会话{}",
                        self.sessions.len(),
                        self.active
                            .as_ref()
                            .map(|id| format!(" · {id}"))
                            .unwrap_or_default()
                    )))
                    .children(list),
            )
            .child(div().flex_1().h_full().overflow_hidden().children(output))
    }
}

fn run_gui(options: &Options) -> std::io::Result<()> {
    let (sessions, output, active) = fetch_snapshot(options)?;
    let session_lines = sessions
        .iter()
        .map(|row| SessionLine {
            title: row.id.clone(),
            detail: row.agent.clone(),
            state: state_of(row),
        })
        .collect::<Vec<_>>();
    let output_lines = output.lines().map(str::to_string).collect::<Vec<_>>();
    let desktop = Desktop {
        sessions: session_lines,
        output_lines,
        active,
    };

    let auto_quit_ms = options.auto_quit_ms;
    let started = std::time::Instant::now();
    if auto_quit_ms > 0 {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(auto_quit_ms));
            println!("desktop: auto-quit after {auto_quit_ms}ms");
            std::process::exit(0);
        });
    }

    gpui::Application::new().run(move |cx: &mut gpui::App| {
        let bounds = gpui::Bounds::centered(None, gpui::size(gpui::px(1100.), gpui::px(700.)), cx);
        cx.open_window(
            gpui::WindowOptions {
                window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |_, cx| cx.new(|_| desktop),
        )
        .expect("open_window");
        println!("desktop: window opened in {:?}", started.elapsed());
        cx.activate(true);
    });
    Ok(())
}

fn main() {
    let options = parse_args();
    let result = if options.probe {
        probe(&options)
    } else {
        run_gui(&options)
    };
    if let Err(err) = result {
        eprintln!("chorus-desktop failed: {err}");
        std::process::exit(1);
    }
}
