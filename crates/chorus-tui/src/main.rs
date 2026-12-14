//! Chorus TUI：连接 daemon，浏览会话、查看实时输出。
//!
//! 用法：
//! - 交互：`chorus-tui --socket <path>`
//! - 快照（CI/脚本）：`chorus-tui --socket <path> --snapshot [--demo]`
//!
//! `--demo`：没有任何会话时自动创建一个演示会话（`echo` + `sleep`），便于端到端验证。

mod app;

use std::io::Write;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use chorus_client::DaemonClient;
use chorus_proto::EventRecord;

use app::{
    AgentRow, App, InputTarget, PluginRow, encode_key, format_audit_entry, format_policy_history,
};
use std::sync::mpsc::Receiver;

static TUI_START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

/// 导出当前会话成果（Markdown 或自包含 HTML），返回状态文案。
fn export_report(client: &mut DaemonClient, app: &App, html: bool) -> String {
    let text = app.output_text();
    let blocks = chorus_core::report::parse_blocks(&text);
    let row = match current_session_row(client, app) {
        Ok(row) => row,
        Err(err) => return format!("导出失败: {err}"),
    };
    let state = match row.exit_code {
        Some(code) => format!("已退出（code={code}）"),
        None if row.interrupted => "可恢复（daemon 重启过）".to_string(),
        None => "运行中".to_string(),
    };
    let meta = chorus_core::report::SessionMeta {
        id: &row.id,
        agent: &row.agent,
        workspace: &row.workspace,
        state: &state,
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let generated_at = chorus_core::report::format_timestamp(now);
    let content = if html {
        chorus_core::report::results_html(&meta, &blocks, &generated_at)
    } else {
        chorus_core::report::results_markdown(&meta, &blocks, &generated_at)
    };
    let dir = std::env::var("CHORUS_EXPORT_DIR")
        .map(std::path::PathBuf::from)
        .or_else(|_| {
            std::env::var("HOME").map(|home| std::path::PathBuf::from(home).join(".chorus-exports"))
        })
        .unwrap_or_else(|_| std::env::temp_dir());
    let suffix = if html { "html" } else { "md" };
    let path = dir.join(format!("chorus-tui-{now}.{suffix}"));
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    match std::fs::write(&path, content) {
        Ok(()) => format!("成果已导出到 {}", path.display()),
        Err(err) => format!("导出失败: {err}"),
    }
}

fn main() {
    let tui_start = std::time::Instant::now();
    TUI_START.get_or_init(|| tui_start);
    let mut socket: Option<PathBuf> = Some(PathBuf::from("/tmp/chorus.sock"));
    let mut tcp: Option<String> = None;
    let mut token: Option<String> = None;
    let mut snapshot = false;
    let mut demo = false;
    let mut session_arg: Option<String> = None;
    let mut include_history = false;
    let mut wait_ms: u64 = 800;
    let mut pairing_panel = false;
    let mut plugins_panel = false;
    let mut sync_panel = false;
    let mut prune_panel = false;
    let mut prune_keep = 20usize;
    let mut policy_panel = false;
    let mut audit_panel = false;
    let mut filter_arg: Option<String> = None;
    let mut audit_filter_arg: Option<String> = None;
    let mut plugin_filter_arg: Option<String> = None;
    let mut sync_config_detail = false;
    let mut results_panel = false;
    let mut search_arg: Option<String> = None;
    let mut agents_panel = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--socket" => socket = Some(PathBuf::from(args.next().expect("--socket 需要参数"))),
            "--tcp" => {
                tcp = Some(args.next().expect("--tcp 需要参数"));
                socket = None;
            }
            "--snapshot" => snapshot = true,
            "--demo" => demo = true,
            "--session" => session_arg = args.next(),
            // --all：连磁盘上的历史会话一起列（daemon 重启后已退出的不在内存里）
            "--all" => include_history = true,
            "--token" => token = args.next(),
            "--pairing" => pairing_panel = true,
            "--plugins" => plugins_panel = true,
            "--sync" => sync_panel = true,
            "--policy" => policy_panel = true,
            "--audit" => audit_panel = true,
            // --prune [N]：清理已退出的会话（保留 N 个，默认 20）
            "--prune" => {
                prune_panel = true;
                if let Some(n) = args.next().and_then(|v| v.parse::<usize>().ok()) {
                    prune_keep = n;
                }
            }
            "--filter" => filter_arg = args.next(),
            "--audit-filter" => audit_filter_arg = args.next(),
            "--plugin-filter" => plugin_filter_arg = args.next(),
            "--sync-config" => sync_config_detail = true,
            "--results" => results_panel = true,
            "--search" => search_arg = args.next(),
            "--agents" => agents_panel = true,
            "--wait-ms" => {
                wait_ms = args.next().and_then(|v| v.parse().ok()).unwrap_or(800);
            }
            other => {
                eprintln!("未知参数: {other}");
                std::process::exit(2);
            }
        }
    }

    // 面板参数（--policy/--audit/--plugins/…）只在 snapshot 模式下渲染。
    // 实测单独传 `--policy` 什么也看不到（只显示普通界面），用户会以为功能坏了。
    if pairing_panel
        || plugins_panel
        || sync_panel
        || policy_panel
        || audit_panel
        || agents_panel
        || results_panel
        || prune_panel
    {
        snapshot = true;
    }

    if let Err(err) = run(RunOptions {
        socket,
        tcp,
        token,
        snapshot,
        demo,
        session_arg,
        include_history,
        prune_panel,
        prune_keep,
        wait_ms,
        pairing_panel,
        plugins_panel,
        sync_panel,
        policy_panel,
        audit_panel,
        filter_arg,
        audit_filter_arg,
        plugin_filter_arg,
        sync_config_detail,
        results_panel,
        search_arg,
        agents_panel,
    }) {
        eprintln!("chorus-tui failed: {err}");
        std::process::exit(1);
    }
}

struct RunOptions {
    socket: Option<PathBuf>,
    tcp: Option<String>,
    token: Option<String>,
    snapshot: bool,
    demo: bool,
    session_arg: Option<String>,
    /// 列表是否包含磁盘上的历史会话。
    include_history: bool,
    /// 是否执行 prune，以及保留多少个已退出会话。
    prune_panel: bool,
    prune_keep: usize,
    wait_ms: u64,
    pairing_panel: bool,
    plugins_panel: bool,
    sync_panel: bool,
    policy_panel: bool,
    audit_panel: bool,
    filter_arg: Option<String>,
    audit_filter_arg: Option<String>,
    plugin_filter_arg: Option<String>,
    sync_config_detail: bool,
    results_panel: bool,
    search_arg: Option<String>,
    agents_panel: bool,
}

/// 快照模式下可选输出启动耗时（`CHORUS_TUI_TIMING=1` 写到 stderr，不污染快照）。
/// 复制文本到系统剪贴板（macOS 用 pbcopy；其它平台写到临时文件并提示路径）。
fn copy_to_clipboard(text: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        use std::io::Write;
        let mut child = std::process::Command::new("pbcopy")
            .stdin(std::process::Stdio::piped())
            .spawn()
            .map_err(|err| err.to_string())?;
        if let Some(stdin) = child.stdin.as_mut() {
            stdin
                .write_all(text.as_bytes())
                .map_err(|err| err.to_string())?;
        }
        let status = child.wait().map_err(|err| err.to_string())?;
        if status.success() {
            Ok(())
        } else {
            Err("pbcopy 返回非 0".into())
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let path = std::env::temp_dir().join("chorus-login-url.txt");
        std::fs::write(&path, text).map_err(|err| err.to_string())?;
        Err(format!("已写入 {}", path.display()))
    }
}

fn report_snapshot_timing() {
    if std::env::var("CHORUS_TUI_TIMING").ok().as_deref() == Some("1") {
        if let Some(started) = TUI_START.get() {
            eprintln!("tui_ready_ms={}", started.elapsed().as_millis());
        }
    }
}

fn current_session_row(
    client: &mut DaemonClient,
    app: &App,
) -> Result<chorus_client::SessionRow, String> {
    let rows = client.list().map_err(|err| err.to_string())?;
    rows.iter()
        .find(|row| Some(&row.id) == app.active.as_ref())
        .or_else(|| rows.first())
        .cloned()
        .ok_or_else(|| "没有可导出的会话".to_string())
}

fn refresh_health(client: &mut DaemonClient, app: &mut App) {
    if let Ok(rows) = client.list_health() {
        app.set_health(&rows);
    }
}

fn audit_lines(
    client: &mut DaemonClient,
    source: Option<&str>,
    since_ms: Option<u64>,
) -> Vec<String> {
    client
        .audit_unified_window(50, source, since_ms, None)
        .unwrap_or_default()
        .iter()
        .map(format_audit_entry)
        .collect()
}

fn plugin_rows(list: Vec<serde_json::Value>) -> Vec<PluginRow> {
    list.into_iter()
        .map(|entry| PluginRow {
            id: entry
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("(unknown)")
                .to_string(),
            kind: entry
                .get("kind")
                .and_then(|v| v.as_str())
                .unwrap_or("?")
                .to_string(),
            status: entry
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or("?")
                .to_string(),
        })
        .collect()
}

fn sync_status_text(status: &serde_json::Value) -> String {
    format!(
        "保险库版本 {} · 凭据 {} 条 · 冲突 {} · epoch {}",
        status["version"].as_u64().unwrap_or(0),
        status["count"].as_u64().unwrap_or(0),
        status["conflicts"].as_u64().unwrap_or(0),
        status["key_epoch"].as_u64().unwrap_or(0)
    )
}

fn storage_text(value: &serde_json::Value) -> String {
    let bytes = value["session_bytes"].as_u64().unwrap_or(0);
    let data = value["data_bytes"].as_u64().unwrap_or(0);
    format!(
        "存储: sessions={} · {} · live={} · exited={} · 数据目录 {}",
        value["sessions"].as_u64().unwrap_or(0),
        human_bytes(bytes),
        value["live"].as_u64().unwrap_or(0),
        value["exited"].as_u64().unwrap_or(0),
        human_bytes(data)
    )
}

fn human_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
    }
}

fn endpoints_text(client: &mut DaemonClient) -> String {
    let info = match client.call(serde_json::json!({"cmd":"info"})) {
        Ok(value) => value,
        Err(_) => return String::new(),
    };
    let endpoints = &info["endpoints"];
    let mut parts = Vec::new();
    for key in ["socket", "tcp", "http", "ws"] {
        if let Some(value) = endpoints.get(key).and_then(serde_json::Value::as_str) {
            parts.push(format!("{key}={value}"));
        }
    }
    if parts.is_empty() {
        return String::new();
    }
    let mut text = format!("监听: {}", parts.join(" "));
    if let Some(uptime) = info["uptime_ms"].as_u64() {
        text.push_str(&format!(" · 运行: {}", human_uptime(uptime)));
    }
    if let Some(version) = info["version"].as_str() {
        let proto = info["proto"].as_u64().unwrap_or(0);
        text.push_str(&format!(" · daemon {version} (proto {proto})"));
    }
    if let Ok(config) = client.config() {
        text.push_str(&format!(" · 配置: {}", config_summary(&config)));
    }
    text
}

fn config_detail_lines(config: &serde_json::Value) -> Vec<String> {
    let entries = config["entries"].as_array().cloned().unwrap_or_default();
    entries
        .into_iter()
        .map(|entry| {
            let value = entry["value"]
                .as_u64()
                .map(|value| value.to_string())
                .unwrap_or_else(|| "-".into());
            let default = entry["default"]
                .as_u64()
                .map(|value| value.to_string())
                .unwrap_or_else(|| "-".into());
            let restart = entry["restart_required"].as_bool().unwrap_or(false);
            format!(
                "{} value={value} default={default} valid={} restart={restart}",
                entry["name"].as_str().unwrap_or("?"),
                entry["valid"].as_bool().unwrap_or(false)
            )
        })
        .collect()
}

fn config_summary(config: &serde_json::Value) -> String {
    let effective = config["effective"].as_array().cloned().unwrap_or_default();
    if !effective.is_empty() {
        return effective
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect::<Vec<_>>()
            .join(" ");
    }
    let invalid = config["invalid"].as_array().cloned().unwrap_or_default();
    if !invalid.is_empty() {
        return format!(
            "非法: {}",
            invalid
                .iter()
                .filter_map(serde_json::Value::as_str)
                .collect::<Vec<_>>()
                .join(" ")
        );
    }
    "全部默认".to_string()
}

fn human_uptime(ms: u64) -> String {
    let total_secs = ms / 1000;
    let hours = total_secs / 3600;
    let minutes = (total_secs % 3600) / 60;
    let seconds = total_secs % 60;
    if hours > 0 {
        format!("{hours}h{minutes:02}m")
    } else if minutes > 0 {
        format!("{minutes}m{seconds:02}s")
    } else {
        format!("{seconds}s")
    }
}

fn sync_storage_text(client: &mut DaemonClient) -> String {
    let storage = client.storage().unwrap_or_default();
    let mut text = storage_text(&storage);
    if let Ok(doctor) = client.doctor() {
        let checks = doctor["checks"].as_array().cloned().unwrap_or_default();
        let count = |status: &str| {
            checks
                .iter()
                .filter(|check| check["status"].as_str() == Some(status))
                .count()
        };
        text.push_str(&format!(
            " · 自检: fail={} warn={}",
            count("fail"),
            count("warn")
        ));
    }
    text
}

fn peer_lines(peers: &[serde_json::Value]) -> Vec<String> {
    peers
        .iter()
        .map(|peer| {
            let pubkey = peer["pubkey"].as_str().unwrap_or("?");
            let short: String = pubkey.chars().take(12).collect();
            format!(
                "{short}… @{} epoch={}",
                peer["addr"].as_str().unwrap_or("-"),
                peer["key_epoch"].as_u64().unwrap_or(0)
            )
        })
        .collect()
}

fn run(options: RunOptions) -> std::io::Result<()> {
    let RunOptions {
        socket,
        tcp,
        token,
        snapshot,
        demo,
        session_arg,
        include_history,
        prune_panel,
        prune_keep,
        wait_ms,
        pairing_panel,
        plugins_panel,
        sync_panel,
        policy_panel,
        audit_panel,
        filter_arg,
        audit_filter_arg,
        plugin_filter_arg,
        sync_config_detail,
        results_panel,
        search_arg,
        agents_panel,
    } = options;
    // prune 是纯命令行操作，不需要 tty：放在任何 TUI 初始化之前。
    if prune_panel {
        let mut client = match &tcp {
            Some(addr) => DaemonClient::connect_tcp(addr.clone())?,
            None => {
                #[cfg(unix)]
                {
                    DaemonClient::connect_unix(socket.as_ref().expect("socket"))?
                }
                #[cfg(not(unix))]
                {
                    return Err(std::io::Error::other("非 Unix 平台请使用 --tcp"));
                }
            }
        };
        match client.call(serde_json::json!({"cmd": "prune", "keep": prune_keep})) {
            Ok(value) => println!(
                "已清理 {} 个已退出会话（保留 {} 个）",
                value["removed"].as_u64().unwrap_or(0),
                prune_keep
            ),
            Err(err) => eprintln!("清理失败: {err}"),
        }
        return Ok(());
    }
    let target = match (&tcp, &socket) {
        (Some(addr), _) => addr.clone(),
        (None, Some(path)) => path.display().to_string(),
        (None, None) => return Err(std::io::Error::other("需要 --socket 或 --tcp")),
    };
    #[allow(unused_variables)]
    let connect = |tcp: &Option<String>, socket: &Option<PathBuf>, token: &Option<String>| {
        let mut client = match tcp {
            Some(addr) => DaemonClient::connect_tcp(addr.clone())?,
            None => {
                #[cfg(unix)]
                {
                    DaemonClient::connect_unix(socket.as_ref().expect("socket"))?
                }
                #[cfg(not(unix))]
                {
                    return Err(std::io::Error::other("非 Unix 平台请使用 --tcp"));
                }
            }
        };
        // TCP 连接必须先认证，再发其它命令
        if let Some(token) = token {
            client.authenticate(token)?;
        }
        client.ping()?;
        Ok::<DaemonClient, std::io::Error>(client)
    };
    let mut client = connect(&tcp, &socket, &token)?;
    let reconnect = {
        let tcp = tcp.clone();
        let socket = socket.clone();
        let token = token.clone();
        move || connect(&tcp, &socket, &token)
    };

    let mut sessions = client.list_with(include_history)?;
    let mut selected = session_arg
        .clone()
        .and_then(|id| sessions.iter().position(|s| s.id == id))
        .or_else(|| sessions.len().checked_sub(1));

    if selected.is_none() && demo {
        let id = client.create(
            "sh",
            &[
                "-c".to_string(),
                "printf 'hello from chorus\\n'; sleep 300".to_string(),
            ],
            "demo-agent",
            "/tmp/workspace",
        )?;
        sessions = client.list()?;
        selected = sessions.iter().position(|s| s.id == id);
    }

    let Some(index) = selected else {
        if snapshot {
            if pairing_panel || plugins_panel || sync_panel || policy_panel || audit_panel {
                let mut app = App::new(target, sessions, 0);
                if pairing_panel {
                    let pubkey = client.device_pubkey().ok();
                    app.open_pairing(pubkey);
                }
                if plugins_panel {
                    let rows = client.plugins().map(plugin_rows).unwrap_or_default();
                    app.open_plugins(rows);
                    if let Some(filter) = plugin_filter_arg.as_ref() {
                        if let Some(panel) = &mut app.plugins {
                            panel.filter = filter.clone();
                        }
                    }
                    if let Some(filter) = plugin_filter_arg.as_ref() {
                        if let Some(panel) = &mut app.plugins {
                            panel.filter = filter.clone();
                        }
                    }
                }
                if sync_panel {
                    let status = client.vault_status().unwrap_or_default();
                    let peers = client.peers_detailed().unwrap_or_default();
                    app.open_sync(
                        sync_status_text(&status),
                        peer_lines(&peers),
                        sync_storage_text(&mut client),
                        endpoints_text(&mut client),
                    );
                    if sync_config_detail {
                        if let Ok(config) = client.config() {
                            app.set_sync_config_detail(config_detail_lines(&config));
                        }
                        app.toggle_sync_config_detail();
                    }
                }
                if results_panel {
                    let blocks = chorus_core::report::parse_blocks(&app.output_text());
                    let items = chorus_core::report::collect_results(&blocks)
                        .into_iter()
                        .map(|(_, title, ok)| (ok, title))
                        .collect();
                    app.open_results(items);
                }
                if audit_panel {
                    let lines = audit_lines(&mut client, None, None);
                    app.open_audit(lines);
                    if let Some(filter) = audit_filter_arg.as_ref() {
                        if let Some(panel) = &mut app.audit_panel {
                            panel.filter = filter.clone();
                        }
                    }
                    if let Some(filter) = audit_filter_arg.as_ref() {
                        if let Some(panel) = &mut app.audit_panel {
                            panel.filter = filter.clone();
                        }
                    }
                }
                if policy_panel {
                    let rules = client.approval_policy().unwrap_or_default();
                    let history = client
                        .approval_policy_history()
                        .unwrap_or_default()
                        .iter()
                        .map(|line| format_policy_history(line))
                        .collect();
                    app.open_policy(rules, history);
                }
                for line in app.snapshot_lines(100, 30)? {
                    println!("{line}");
                }
                report_snapshot_timing();
                return Ok(());
            }
            // 与交互模式保持一致的措辞，并给出可执行的下一步。
            // 原来只打印 "no sessions"：英文、无指引，与交互模式的中文提示不一致。
            println!("没有会话。用 `--demo` 自动创建一个演示会话，");
            println!(
                "或先执行 `chorus-cli create --program <agent> --agent <名字> --workspace <目录>`。"
            );
            report_snapshot_timing();
            return Ok(());
        }
        return Err(std::io::Error::other(
            "没有会话；用 --demo 自动创建，或先通过 daemon 创建",
        ));
    };

    let session_id = sessions[index].id.clone();
    let mut app = App::new(target, sessions, index);
    refresh_health(&mut client, &mut app);
    let rx = subscribe_session(&mut client, &mut app, &session_id)?;

    if snapshot {
        if let Some(filter) = filter_arg.as_ref() {
            app.session_filter = filter.clone();
        }
        // 给实时事件一点时间（demo 会话输出在创建后立即产生）
        let deadline = Instant::now() + Duration::from_millis(wait_ms);
        while Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(record) => {
                    let _ = app.apply(&record);
                }
                Err(_) => continue,
            }
        }
        if pairing_panel {
            let pubkey = client.device_pubkey().ok();
            app.open_pairing(pubkey);
        }
        if plugins_panel {
            let rows = client.plugins().map(plugin_rows).unwrap_or_default();
            app.open_plugins(rows);
            if let Some(filter) = plugin_filter_arg.as_ref() {
                if let Some(panel) = &mut app.plugins {
                    panel.filter = filter.clone();
                }
            }
        }
        if sync_panel {
            let status = client.vault_status().unwrap_or_default();
            let peers = client.peers_detailed().unwrap_or_default();
            app.open_sync(
                sync_status_text(&status),
                peer_lines(&peers),
                sync_storage_text(&mut client),
                endpoints_text(&mut client),
            );
            if sync_config_detail {
                if let Ok(config) = client.config() {
                    app.set_sync_config_detail(config_detail_lines(&config));
                }
                app.toggle_sync_config_detail();
            }
        }
        if let Some(query) = search_arg.as_ref() {
            app.search_query = query.clone();
            app.search_hit_index = 0;
            app.search_scroll_line = 0;
            app.search_jump(0);
        }
        if agents_panel {
            let rows = client
                .agents()
                .unwrap_or_default()
                .iter()
                .map(|value| AgentRow {
                    id: value["id"].as_str().unwrap_or("?").to_string(),
                    program: value["program"].as_str().unwrap_or("").to_string(),
                    installed: value["installed"].as_bool().unwrap_or(false),
                    protocol: value["protocol"].as_str().unwrap_or("cli").to_string(),
                    version: value["version"].as_str().unwrap_or("").to_string(),
                    description: value["description"].as_str().unwrap_or("").to_string(),
                })
                .collect();
            app.open_agents(rows);
        }
        if results_panel {
            let blocks = chorus_core::report::parse_blocks(&app.output_text());
            let items = chorus_core::report::collect_results(&blocks)
                .into_iter()
                .map(|(_, title, ok)| (ok, title))
                .collect();
            app.open_results(items);
        }
        if audit_panel {
            let lines = audit_lines(&mut client, None, None);
            app.open_audit(lines);
            if let Some(filter) = audit_filter_arg.as_ref() {
                if let Some(panel) = &mut app.audit_panel {
                    panel.filter = filter.clone();
                }
            }
        }
        if policy_panel {
            let rules = client.approval_policy().unwrap_or_default();
            let history = client
                .approval_policy_history()
                .unwrap_or_default()
                .iter()
                .map(|line| format_policy_history(line))
                .collect();
            app.open_policy(rules, history);
        }
        let lines = app.snapshot_lines(100, 30)?;
        let mut stdout = std::io::stdout();
        for line in lines {
            writeln!(stdout, "{}", line)?;
        }
        report_snapshot_timing();
        return Ok(());
    }

    run_interactive(&mut client, &mut app, rx, reconnect)
}

/// 订阅会话：若日志已压缩则先用快照填屏，再从快照之后续订。
fn subscribe_session(
    client: &mut DaemonClient,
    app: &mut App,
    id: &str,
) -> std::io::Result<Receiver<EventRecord>> {
    let mut from = 0u64;
    if let Ok(snap) = client.snapshot(id, 8192) {
        if snap["truncated"].as_bool() == Some(true) {
            let tail = snap["tail"].as_str().unwrap_or("");
            app.seed_screen(tail);
            from = snap["last_seq"].as_u64().unwrap_or(0).saturating_add(1);
        }
    }
    let (replay, rx) = client.subscribe(id, from)?;
    let applied = replay.len();
    for record in &replay {
        let replies = app.apply(record);
        if !replies.is_empty() {
            let _ = client.input(id, &String::from_utf8_lossy(&replies));
        }
    }
    debug_log(&format!(
        "subscribed {id} from={from} replay={applied} output_len={}",
        app.output_text().len()
    ));
    Ok(rx)
}

fn debug_log(message: &str) {
    if let Ok(path) = std::env::var("CHORUS_TUI_DEBUG") {
        use std::io::Write as _;
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            let _ = writeln!(file, "[tui] {message}");
        }
    }
}

fn run_interactive(
    client: &mut DaemonClient,
    app: &mut App,
    mut rx: std::sync::mpsc::Receiver<EventRecord>,
    reconnect: impl Fn() -> std::io::Result<DaemonClient>,
) -> std::io::Result<()> {
    use crossterm::event::{self, Event as TermEvent, KeyCode, KeyModifiers};
    use crossterm::terminal::{
        EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
    };
    use ratatui::Terminal;
    use ratatui::backend::CrosstermBackend;

    enable_raw_mode()?;
    let mut stdout = std::io::stdout();
    crossterm::execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let mut subscribed = app.active.clone();
    let mut last_health = Instant::now();
    let mut was_disconnected = false;
    // 跨轮「需要重绘」标记：按键在 draw 之后处理，必须留到下一轮消费，
    // 否则那次输入带来的界面变化会丢失（实测：全局搜索面板不显示）。
    let mut pending_dirty = true;
    let result = (|| -> std::io::Result<()> {
        loop {
            // 切换会话后重新订阅（j/k、n、c 都会改 active）
            if app.active != subscribed {
                debug_log(&format!(
                    "switch subscription: {:?} -> {:?}",
                    subscribed, app.active
                ));
                if let Some(id) = app.active.clone() {
                    app.clear_output();
                    match subscribe_session(client, app, &id) {
                        Ok(new_rx) => {
                            rx = new_rx;
                            subscribed = Some(id);
                        }
                        Err(err) => {
                            app.status = format!("subscribe failed: {err}");
                            pending_dirty = true;
                        }
                    }
                }
            }
            // 连接健康检查：用独立探测连接判断 daemon 是否存活；
            // 观察到断开后，等 daemon 恢复时重建主连接并重新订阅
            if last_health.elapsed() >= Duration::from_secs(2) {
                last_health = Instant::now();
                let probe_ok = reconnect().is_ok();
                if !probe_ok {
                    was_disconnected = true;
                    app.status = "daemon 连接断开（等待恢复…）".into();
                    pending_dirty = true;
                } else if was_disconnected {
                    match reconnect() {
                        Ok(new_client) => {
                            *client = new_client;
                            was_disconnected = false;
                            match client.list() {
                                Ok(sessions) => {
                                    let old_active = app.active.clone().unwrap_or_default();
                                    let active_live = sessions.iter().any(|session| {
                                        session.id == old_active && !session.interrupted
                                    });
                                    if active_live {
                                        app.replace_sessions(sessions, &old_active);
                                        refresh_health(client, app);
                                        app.status = "已重新连接 daemon".into();
                                        pending_dirty = true;
                                    } else if sessions.iter().any(|session| {
                                        session.id == old_active && session.interrupted
                                    }) {
                                        // 旧会话被标记 interrupted：自动 resume 并切过去
                                        match client.resume(&old_active) {
                                            Ok(new_id) => match client.list() {
                                                Ok(list) => {
                                                    app.replace_sessions(list, &new_id);
                                                    refresh_health(client, app);
                                                    app.status = format!(
                                                        "已重新连接，会话已恢复（{old_active} → {new_id}）"
                                                    );
                                                }
                                                Err(err) => {
                                                    app.status = format!("恢复后刷新失败: {err}")
                                                }
                                            },
                                            Err(err) => app.status = format!("会话恢复失败: {err}"),
                                        }
                                    } else if let Some(first) = sessions
                                        .iter()
                                        .find(|session| !session.interrupted)
                                        .map(|session| session.id.clone())
                                    {
                                        app.replace_sessions(sessions, &first);
                                        refresh_health(client, app);
                                        app.status = "已重新连接 daemon（切换可用会话）".into();
                                    } else {
                                        app.replace_sessions(sessions, &old_active);
                                        refresh_health(client, app);
                                        app.status = "已重新连接 daemon（无可用会话）".into();
                                    }
                                }
                                Err(err) => app.status = format!("重连后刷新列表失败: {err}"),
                            }
                            subscribed = None;
                            // 重连分支改的是 app.status 等状态，没有事件触发重绘，
                            // 必须显式请求（否则界面上看不到「已重新连接」）。
                            pending_dirty = true;
                        }
                        Err(_) => app.status = "daemon 恢复中（重试…）".into(),
                    }
                }
            }
            // 只在确有变化时重绘：此前每轮（50ms）无条件 draw，空闲时
            // 等于每秒 20 次全屏重绘（实测 TUI 空载 CPU 7%）。
            //
            // `dirty` 必须跨轮保留：按键在 draw 之后才被处理，若用局部变量，
            // 该次输入带来的界面变化会丢到下一轮（下一轮若无事件则完全不重绘）。
            let mut dirty = std::mem::take(&mut pending_dirty);
            while let Ok(record) = rx.try_recv() {
                let replies = app.apply(&record);
                if !replies.is_empty()
                    && let Some(id) = app.active.clone()
                {
                    let _ = client.input(&id, &String::from_utf8_lossy(&replies));
                }
                dirty = true;
            }
            // 静默秒数每秒推进一次（需要重绘），其余时间不重绘
            let quiet_secs = app
                .last_output_at
                .map(|at| at.elapsed().as_secs())
                .filter(|secs| *secs >= 20)
                .unwrap_or(0);
            if quiet_secs != app.last_quiet_shown {
                app.last_quiet_shown = quiet_secs;
                dirty = true;
            }
            if dirty {
                terminal.draw(|frame| app.render(frame))?;
            }
            if event::poll(Duration::from_millis(50))? {
                // 处理完按键后置位 pending_dirty，由下一轮消费
                pending_dirty = true;
                let term_event = event::read()?;
                if let TermEvent::Resize(cols, rows) = term_event {
                    app.emulator.resize(rows, cols);
                    if let Some(id) = app.active.clone() {
                        let _ = client.resize(&id, rows, cols);
                    }
                }
                // 只处理按键事件；其它事件（鼠标/焦点）忽略
                debug_log(&format!("key event: {:?}", term_event));
                let TermEvent::Key(key) = term_event else {
                    if !app.running {
                        break;
                    }
                    continue;
                };
                match key.code {
                    // Ctrl+B：原始按键转发开关；开启后所有按键原样发给会话（含方向键/Esc）
                    KeyCode::Char('b') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                        app.raw_mode = !app.raw_mode;
                        app.status = if app.raw_mode {
                            "原始按键模式：按键直接发送给会话，Ctrl+B 退出".into()
                        } else {
                            "已退出原始按键模式".into()
                        };
                    }
                    _ if app.raw_mode => {
                        if let Some(bytes) = encode_key(&key)
                            && let Some(id) = app.active.clone()
                        {
                            let _ = client.input(&id, &String::from_utf8_lossy(&bytes));
                        }
                    }
                    KeyCode::Char('f') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                        app.begin_search()
                    }
                    KeyCode::Char('g') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                        app.global_results = None;
                        app.status = "全局搜索：输入关键词后 Enter（扫描所有会话）".into();
                        app.input_target = InputTarget::GlobalSearch;
                        app.input_mode = true;
                        app.input.clear();
                    }
                    // 输入模式优先：所有按键都进入输入缓冲
                    KeyCode::Esc if app.input_mode => app.cancel_input(),
                    KeyCode::Enter if app.input_mode => {
                        let target = app.input_target;
                        let line = app.take_input();
                        match target {
                            InputTarget::Session => {
                                if let Some(id) = app.active.clone() {
                                    let payload = format!("{line}\n");
                                    match client.input(&id, &payload) {
                                        Ok(()) => {
                                            app.status = format!("已发送: {line}");
                                            app.clear_attention();
                                        }
                                        Err(err) => app.status = format!("发送失败: {err}"),
                                    }
                                }
                            }
                            InputTarget::PairingPeer => match client.pair_initiate(&line) {
                                Ok((id, code)) => {
                                    if let Some(panel) = &mut app.pairing {
                                        panel.peer = line.clone();
                                    }
                                    app.pairing_initiated(id, code);
                                    app.status = "配对已发起，请核对短码后按 c 确认".into();
                                }
                                Err(err) => app.status = format!("发起配对失败: {err}"),
                            },
                            InputTarget::Search => {
                                app.input = line;
                                app.commit_search();
                            }
                            InputTarget::GlobalSearch => {
                                let query = line.trim().to_string();
                                if query.is_empty() {
                                    app.status = "搜索关键词为空".into();
                                } else {
                                    match client.search(&query, None, 200) {
                                        Ok(value) => {
                                            let hits: Vec<(String, String, u64, String)> =
                                                value["hits"]
                                                    .as_array()
                                                    .map(|rows| {
                                                        rows.iter()
                                                            .map(|row| {
                                                                (
                                                                    row["agent"]
                                                                        .as_str()
                                                                        .unwrap_or("?")
                                                                        .to_string(),
                                                                    row["session"]
                                                                        .as_str()
                                                                        .unwrap_or("")
                                                                        .to_string(),
                                                                    row["line_no"]
                                                                        .as_u64()
                                                                        .unwrap_or(0),
                                                                    row["text"]
                                                                        .as_str()
                                                                        .unwrap_or("")
                                                                        .to_string(),
                                                                )
                                                            })
                                                            .collect()
                                                    })
                                                    .unwrap_or_default();
                                            let scanned =
                                                value["scanned_sessions"].as_u64().unwrap_or(0);
                                            app.global_status = format!(
                                                "全局搜索「{query}」：扫描 {scanned} 会话，{} 处命中",
                                                hits.len()
                                            );
                                            app.status = app.global_status.clone();
                                            app.global_results = Some(hits);
                                        }
                                        Err(err) => app.status = format!("搜索失败: {err}"),
                                    }
                                }
                            }
                            InputTarget::PairingSealed => {
                                let path = line.clone();
                                match std::fs::read_to_string(&path) {
                                    Ok(sealed) => {
                                        let id = app
                                            .pairing
                                            .as_ref()
                                            .and_then(|p| p.id.clone())
                                            .unwrap_or_default();
                                        match client.pair_complete(&id, sealed.trim()) {
                                            Ok(imported) => {
                                                app.status =
                                                    format!("配对完成，导入 {imported} 条凭据");
                                                app.close_pairing();
                                            }
                                            Err(err) => app.status = format!("导入失败: {err}"),
                                        }
                                    }
                                    Err(err) => app.status = format!("读取密文文件失败: {err}"),
                                }
                            }
                        }
                    }
                    KeyCode::Backspace if app.input_mode => app.backspace(),
                    KeyCode::Char(ch) if app.input_mode => app.push_char(ch),
                    // 配对面板（非输入模式）
                    KeyCode::Char('p') => {
                        if app.pairing.is_some() {
                            app.close_pairing();
                            app.status = "已关闭配对面板".into();
                        } else {
                            match client.device_pubkey() {
                                Ok(pubkey) => app.open_pairing(Some(pubkey)),
                                Err(err) => {
                                    app.open_pairing(None);
                                    app.status = format!("读取设备公钥失败: {err}");
                                }
                            }
                        }
                    }
                    KeyCode::Char('i') if app.pairing.is_some() => app.begin_pairing_input(),
                    KeyCode::Char('c') if app.pairing.is_some() => {
                        if let Some(id) = app.pairing.as_ref().and_then(|p| p.id.clone()) {
                            match client.pair_confirm(&id) {
                                Ok(sealed) => {
                                    let path = format!("/tmp/chorus-pairing-{id}.sealed");
                                    if let Err(err) = std::fs::write(&path, &sealed) {
                                        app.status = format!("保存密文失败: {err}");
                                    } else {
                                        app.pairing_confirmed(path.clone());
                                        app.status = format!("已确认，密文已保存: {path}");
                                    }
                                }
                                Err(err) => app.status = format!("确认失败: {err}"),
                            }
                        }
                    }
                    KeyCode::Char('o') if app.pairing.is_some() => app.begin_pairing_sealed_input(),
                    KeyCode::Char('l') => {
                        if app.plugins.is_some() {
                            app.close_plugins();
                            app.status = "已关闭插件面板".into();
                        } else {
                            match client.plugins() {
                                Ok(list) => app.open_plugins(plugin_rows(list)),
                                Err(err) => {
                                    app.open_plugins(Vec::new());
                                    app.status = format!("读取插件失败: {err}");
                                }
                            }
                        }
                    }
                    KeyCode::Enter if app.agent_panel.is_some() => {
                        if let Some(agent) = app.selected_agent() {
                            let workspace = app.agent_workspace();
                            let want_worktree = app
                                .agent_panel
                                .as_ref()
                                .map(|panel| panel.worktree)
                                .unwrap_or(false);
                            match client.create_with_worktree(
                                &agent.program,
                                &[],
                                &agent.id,
                                &workspace,
                                want_worktree,
                            ) {
                                Ok(id) => {
                                    app.close_agents();
                                    app.status = format!(
                                        "已创建 {} 会话（{}）",
                                        agent.id,
                                        &id[..id.len().min(12)]
                                    );
                                    if let Ok(sessions) = client.list() {
                                        app.replace_sessions(sessions, &id);
                                    }
                                }
                                Err(err) => app.status = format!("创建失败: {err}"),
                            }
                        } else {
                            // 状态栏空间有限，但至少要指出下一步：按 a 打开 agent 面板，
                            // 能看到全部适配器与安装情况。（`s` 是 ping，不是建 shell 会话，
                            // 不要在这里提 —— 曾差点给出错误指引。）
                            app.status =
                                "该 agent 未安装（按 a 看本机已装哪些；或用 CLI 建 shell 会话）"
                                    .into();
                        }
                    }
                    KeyCode::Tab if app.agent_panel.is_some() => app.agent_toggle_focus(),
                    // L：列出当前有效的分享链接（能发不能收是真实缺口）
                    KeyCode::Char('L') => {
                        match client.call(serde_json::json!({"cmd": "share-list"})) {
                            Ok(value) => {
                                let rows = value["shares"].as_array().cloned().unwrap_or_default();
                                if rows.is_empty() {
                                    app.status = "没有有效分享".into();
                                } else {
                                    let brief: Vec<String> = rows
                                        .iter()
                                        .take(3)
                                        .map(|row| {
                                            format!(
                                                "{} ({}s)",
                                                row["token_prefix"].as_str().unwrap_or("-"),
                                                row["remaining_seconds"].as_u64().unwrap_or(0)
                                            )
                                        })
                                        .collect();
                                    app.status = format!(
                                        "有效分享 {} 个: {}",
                                        rows.len(),
                                        brief.join(" · ")
                                    );
                                }
                            }
                            Err(err) => app.status = format!("列出分享失败: {err}"),
                        }
                    }
                    // X：撤销最近创建的分享（链接外泄时的补救）
                    KeyCode::Char('X') => {
                        match client.call(serde_json::json!({"cmd": "share-list"})) {
                            Ok(value) => {
                                let rows = value["shares"].as_array().cloned().unwrap_or_default();
                                match rows.first().and_then(|r| r["token_prefix"].as_str()) {
                                    Some(token) => {
                                        let token = token.to_string();
                                        match client.call(serde_json::json!({
                                            "cmd": "share-revoke", "token": token
                                        })) {
                                            Ok(_) => app.status = format!("已撤销分享 {token}"),
                                            Err(err) => app.status = format!("撤销失败: {err}"),
                                        }
                                    }
                                    None => app.status = "没有可撤销的分享".into(),
                                }
                            }
                            Err(err) => app.status = format!("撤销分享失败: {err}"),
                        }
                    }
                    // S：生成当前会话的只读分享链接（Web/桌面/CLI 都有，TUI 此前缺失）
                    KeyCode::Char('S') => {
                        if let Some(id) = app.active.clone() {
                            match client.call(serde_json::json!({
                                "cmd": "share-create", "session": id, "ttl_seconds": 86400
                            })) {
                                Ok(value) if value["ok"].as_bool() == Some(true) => {
                                    let url = value["url"].as_str().unwrap_or("");
                                    app.status = format!("分享链接（24h）: {url}");
                                }
                                Ok(value) => {
                                    app.status = value["error"]
                                        .as_str()
                                        .unwrap_or("生成分享链接失败")
                                        .to_string();
                                }
                                Err(err) => app.status = format!("生成分享失败: {err}"),
                            }
                        } else {
                            app.status = "没有活动会话".into();
                        }
                    }
                    // W：预览并合并当前会话的 worktree 改动（worktree 功能的闭环）
                    KeyCode::Char('W') => {
                        // 已预览过同一会话 → 这次是确认合并
                        if let Some(pending) = app.pending_merge.clone() {
                            app.pending_merge = None;
                            let workspace = app
                                .sessions
                                .iter()
                                .find(|row| row.id == pending)
                                .map(|row| row.workspace.clone())
                                .unwrap_or_default();
                            let repo = workspace
                                .split("/.chorus/worktrees/")
                                .next()
                                .unwrap_or(&workspace)
                                .to_string();
                            let mut payload = serde_json::json!({
                                "cmd": "worktree-merge", "session": pending, "workspace": repo
                            });
                            // 若用户配置了校验命令（CHORUS_VERIFY_CMD），合并后自动运行
                            if let Ok(cmd) = std::env::var("CHORUS_VERIFY_CMD")
                                && !cmd.trim().is_empty()
                            {
                                payload["verify"] = serde_json::json!(cmd);
                                app.status = format!("合并中并校验：{cmd}");
                            }
                            match client.call(payload) {
                                Ok(value) if value["ok"].as_bool() == Some(true) => {
                                    app.status =
                                        value["message"].as_str().unwrap_or("已合并").to_string();
                                }
                                Ok(value) => {
                                    app.status =
                                        value["error"].as_str().unwrap_or("合并失败").to_string();
                                }
                                Err(err) => app.status = format!("合并失败: {err}"),
                            }
                            continue;
                        }
                        if let Some(id) = app.active.clone() {
                            match client.call(serde_json::json!({
                                "cmd": "worktree-status", "session": id
                            })) {
                                Ok(value) if value["ok"].as_bool() == Some(true) => {
                                    let files = value["files"].as_u64().unwrap_or(0);
                                    let stat = value["shortstat"].as_str().unwrap_or("");
                                    if files == 0 {
                                        app.status = "该会话的 worktree 没有改动".into();
                                    } else {
                                        // 合并前把「会带进来什么」写进状态，避免盲合并
                                        app.status = format!(
                                            "worktree {files} 个文件改动（{stat}）· 再按 W 确认合并"
                                        );
                                        app.pending_merge = Some(id);
                                    }
                                }
                                Ok(value) => {
                                    app.status = value["error"]
                                        .as_str()
                                        .unwrap_or("该会话没有独立 worktree")
                                        .to_string();
                                }
                                Err(err) => app.status = format!("查询失败: {err}"),
                            }
                        } else {
                            app.status = "没有活动会话".into();
                        }
                    }
                    KeyCode::Char('w') if app.agent_panel.is_some() => {
                        if let Some(panel) = app.agent_panel.as_mut() {
                            panel.worktree = !panel.worktree;
                            let state = if panel.worktree { "开" } else { "关" };
                            app.status = format!("独立 git worktree：{state}（需 git 仓库）");
                        }
                    }
                    KeyCode::Char('r') if app.agent_panel.is_some() => {
                        if let Ok(value) = client.agents_refresh() {
                            let rows = value
                                .iter()
                                .map(|v| AgentRow {
                                    id: v["id"].as_str().unwrap_or("?").to_string(),
                                    program: v["program"].as_str().unwrap_or("").to_string(),
                                    installed: v["installed"].as_bool().unwrap_or(false),
                                    protocol: v["protocol"].as_str().unwrap_or("cli").to_string(),
                                    version: v["version"].as_str().unwrap_or("").to_string(),
                                    description: v["description"]
                                        .as_str()
                                        .unwrap_or("")
                                        .to_string(),
                                })
                                .collect();
                            app.refresh_agents(rows);
                        } else {
                            app.status = "刷新 agent 失败".into();
                        }
                    }
                    KeyCode::Backspace
                        if app
                            .agent_panel
                            .as_ref()
                            .is_some_and(|panel| panel.editing_workspace) =>
                    {
                        app.agent_workspace_backspace()
                    }
                    KeyCode::Char(ch)
                        if app
                            .agent_panel
                            .as_ref()
                            .is_some_and(|panel| panel.editing_workspace) =>
                    {
                        app.agent_workspace_push(ch)
                    }
                    KeyCode::Up if app.agent_panel.is_some() => app.agent_move(-1),
                    KeyCode::Down if app.agent_panel.is_some() => app.agent_move(1),
                    KeyCode::Esc if app.agent_panel.is_some() => app.close_agents(),
                    KeyCode::Char('a') if app.agent_panel.is_some() => app.close_agents(),
                    KeyCode::Up if app.results_panel.is_some() => app.results_move(-1),
                    KeyCode::Down if app.results_panel.is_some() => app.results_move(1),
                    KeyCode::Esc if app.results_panel.is_some() => app.close_results(),
                    KeyCode::Char('R') => {
                        let blocks = chorus_core::report::parse_blocks(&app.output_text());
                        let items = chorus_core::report::collect_results(&blocks)
                            .into_iter()
                            .map(|(_, title, ok)| (ok, title))
                            .collect();
                        app.open_results(items);
                    }
                    KeyCode::Up if app.plugins.is_some() => app.plugins_move(-1),
                    KeyCode::Down if app.plugins.is_some() => app.plugins_move(1),
                    KeyCode::Char('r') if app.plugins.is_some() => {
                        if let Some(id) = app.selected_plugin() {
                            match client.plugin_run(&id) {
                                Ok(result) => {
                                    app.set_plugin_message(format!("{id} 运行结果: {result}"))
                                }
                                Err(err) => app.set_plugin_message(format!("{id} 运行失败: {err}")),
                            }
                        }
                    }
                    KeyCode::Up if app.policy_panel.is_some() => app.policy_move(-1),
                    KeyCode::Down if app.policy_panel.is_some() => app.policy_move(1),
                    KeyCode::Char('a') if app.policy_panel.is_some() => {
                        let workspace = app
                            .sessions
                            .get(app.selected)
                            .map(|session| session.workspace.clone())
                            .unwrap_or_default();
                        if workspace.is_empty() {
                            app.set_policy_message("当前会话没有工作区");
                        } else {
                            match client.approval_policy_allow(&workspace) {
                                Ok(rules) => {
                                    let history = client
                                        .approval_policy_history()
                                        .unwrap_or_default()
                                        .iter()
                                        .map(|line| format_policy_history(line))
                                        .collect();
                                    app.update_policy(rules, history);
                                    app.set_policy_message(format!("已允许: {workspace}"));
                                }
                                Err(err) => app.set_policy_message(format!("添加失败: {err}")),
                            }
                        }
                    }
                    KeyCode::Char('d') if app.policy_panel.is_some() => {
                        if let Some(rule) = app.selected_policy() {
                            match client.approval_policy_deny(&rule) {
                                Ok(rules) => {
                                    let history = client
                                        .approval_policy_history()
                                        .unwrap_or_default()
                                        .iter()
                                        .map(|line| format_policy_history(line))
                                        .collect();
                                    app.update_policy(rules, history);
                                    app.set_policy_message(format!("已移除: {rule}"));
                                }
                                Err(err) => app.set_policy_message(format!("移除失败: {err}")),
                            }
                        }
                    }
                    // Ctrl+U：复制登录链接（长 URL 在状态栏放不下，必须能整段取走）
                    // d：查看待审批改动的完整 diff（批准前必须能看到改什么）
                    KeyCode::Char('d') if app.pending_approval.is_some() => {
                        app.toggle_approval_detail();
                    }
                    KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                        match app.login_url() {
                            Some(url) => match copy_to_clipboard(&url) {
                                Ok(()) => {
                                    app.status = format!("登录链接已复制（{} 字符）", url.len())
                                }
                                Err(err) => app.status = format!("复制失败: {err}（链接: {url}）"),
                            },
                            None => app.status = "当前屏幕没有可复制的链接".into(),
                        }
                    }
                    KeyCode::Char('u') => {
                        if app.audit_panel.is_some() {
                            app.close_audit();
                        } else {
                            let lines = audit_lines(client, None, None);
                            app.open_audit(lines);
                        }
                    }
                    KeyCode::Char('r') if app.audit_panel.is_some() => {
                        let source = app
                            .audit_panel
                            .as_ref()
                            .and_then(|panel| panel.source.clone());
                        let since = app.audit_since_ms();
                        let lines = audit_lines(client, source.as_deref(), since);
                        app.update_audit(lines);
                        app.status = "审计已刷新".into();
                    }
                    KeyCode::Char('f') if app.audit_panel.is_some() => {
                        let source = app.cycle_audit_source();
                        let since = app.audit_since_ms();
                        let lines = audit_lines(client, source.as_deref(), since);
                        app.update_audit(lines);
                        app.status =
                            format!("审计来源: {}", source.unwrap_or_else(|| "全部".into()));
                    }
                    KeyCode::Char('t') if app.audit_panel.is_some() => {
                        app.cycle_audit_window();
                        let source = app
                            .audit_panel
                            .as_ref()
                            .and_then(|panel| panel.source.clone());
                        let since = app.audit_since_ms();
                        let lines = audit_lines(client, source.as_deref(), since);
                        app.update_audit(lines);
                        app.status = "审计时间窗口已切换".into();
                    }
                    KeyCode::Char('o') => {
                        if app.policy_panel.is_some() {
                            app.close_policy();
                        } else {
                            match client.approval_policy() {
                                Ok(rules) => {
                                    let history = client
                                        .approval_policy_history()
                                        .unwrap_or_default()
                                        .iter()
                                        .map(|line| format_policy_history(line))
                                        .collect();
                                    app.open_policy(rules, history)
                                }
                                Err(err) => {
                                    app.open_policy(Vec::new(), Vec::new());
                                    app.set_policy_message(format!("读取策略失败: {err}"));
                                }
                            }
                        }
                    }
                    KeyCode::Char('v') => {
                        if app.sync_panel.is_some() {
                            app.close_sync();
                            app.status = "已关闭同步面板".into();
                        } else {
                            match (client.vault_status(), client.peers_detailed()) {
                                (Ok(status), Ok(peers)) => app.open_sync(
                                    sync_status_text(&status),
                                    peer_lines(&peers),
                                    sync_storage_text(client),
                                    endpoints_text(client),
                                ),
                                (Err(err), _) | (_, Err(err)) => app.open_sync(
                                    format!("读取同步状态失败: {err}"),
                                    Vec::new(),
                                    String::new(),
                                    String::new(),
                                ),
                            }
                        }
                    }
                    KeyCode::Char('c') if app.sync_panel.is_some() => {
                        let detail = client
                            .config()
                            .map(|config| config_detail_lines(&config))
                            .unwrap_or_default();
                        app.set_sync_config_detail(detail);
                        app.toggle_sync_config_detail();
                    }
                    KeyCode::Char('r') if app.sync_panel.is_some() => match client.vault_rotate() {
                        Ok(version) => {
                            let status = client.vault_status().unwrap_or_default();
                            let peers = client.peers_detailed().unwrap_or_default();
                            app.update_sync(sync_status_text(&status), peer_lines(&peers));
                            app.set_sync_message(format!("轮换完成，新版本 {version}"));
                        }
                        Err(err) => app.set_sync_message(format!("轮换失败: {err}")),
                    },
                    KeyCode::Esc if !app.search_query.is_empty() => app.clear_search(),
                    KeyCode::Char('n') if !app.search_query.is_empty() => app.search_jump(1),
                    KeyCode::Char('N') if !app.search_query.is_empty() => app.search_jump(-1),
                    KeyCode::Esc if app.global_results.is_some() => {
                        app.global_results = None;
                        app.status = "已关闭全局搜索".into();
                    }
                    KeyCode::Esc if app.audit_panel.is_some() => app.close_audit(),
                    KeyCode::Esc if app.policy_panel.is_some() => app.close_policy(),
                    KeyCode::Esc if app.sync_panel.is_some() => app.close_sync(),
                    KeyCode::Esc if app.plugins.is_some() => app.close_plugins(),
                    KeyCode::Esc if app.pairing.is_some() => app.close_pairing(),
                    // 过滤输入模式优先于普通快捷键
                    KeyCode::Char('/') if app.plugins.as_ref().is_some_and(|p| p.filter_mode) => {}
                    KeyCode::Char('/')
                        if app.plugins.is_some()
                            && !app.plugins.as_ref().is_some_and(|p| p.filter_mode) =>
                    {
                        app.begin_plugin_filter()
                    }
                    KeyCode::Char('/')
                        if app.audit_panel.as_ref().is_some_and(|p| p.filter_mode) => {}
                    KeyCode::Char('/')
                        if app.audit_panel.is_some()
                            && !app.audit_panel.as_ref().is_some_and(|p| p.filter_mode) =>
                    {
                        app.begin_audit_filter()
                    }
                    KeyCode::Char('/') if !app.filter_mode => app.begin_filter(),
                    KeyCode::Enter if app.plugins.as_ref().is_some_and(|p| p.filter_mode) => {
                        app.commit_plugin_filter()
                    }
                    KeyCode::Esc if app.plugins.as_ref().is_some_and(|p| p.filter_mode) => {
                        app.clear_plugin_filter()
                    }
                    KeyCode::Backspace if app.plugins.as_ref().is_some_and(|p| p.filter_mode) => {
                        app.pop_plugin_filter_char()
                    }
                    KeyCode::Char(ch) if app.plugins.as_ref().is_some_and(|p| p.filter_mode) => {
                        app.push_plugin_filter_char(ch)
                    }
                    KeyCode::Enter if app.audit_panel.as_ref().is_some_and(|p| p.filter_mode) => {
                        app.commit_audit_filter()
                    }
                    KeyCode::Esc if app.audit_panel.as_ref().is_some_and(|p| p.filter_mode) => {
                        app.clear_audit_filter()
                    }
                    KeyCode::Backspace
                        if app.audit_panel.as_ref().is_some_and(|p| p.filter_mode) =>
                    {
                        app.pop_audit_filter_char()
                    }
                    KeyCode::Char(ch)
                        if app.audit_panel.as_ref().is_some_and(|p| p.filter_mode) =>
                    {
                        app.push_audit_filter_char(ch)
                    }
                    KeyCode::Enter if app.filter_mode => app.commit_filter(),
                    KeyCode::Esc if app.filter_mode => app.clear_filter(),
                    KeyCode::Backspace if app.filter_mode => app.pop_filter_char(),
                    KeyCode::Char(ch) if app.filter_mode => app.push_filter_char(ch),
                    // 普通模式
                    KeyCode::Char('q') | KeyCode::Esc => break,
                    // x：一键导出诊断包（doctor/storage/sessions/audit/事件尾部）
                    KeyCode::Char('E') => {
                        app.status = export_report(client, app, false);
                    }
                    KeyCode::Char('H') => {
                        app.status = export_report(client, app, true);
                    }
                    KeyCode::Char('x') => match client.diagnostics() {
                        Ok(value) => {
                            let text = serde_json::to_string_pretty(&value)
                                .unwrap_or_else(|_| "{}".into());
                            let name = format!(
                                "chorus-diagnostics-{}.json",
                                std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)
                                    .map(|d| d.as_millis())
                                    .unwrap_or(0)
                            );
                            match std::fs::write(&name, format!("{text}\n")) {
                                Ok(()) => app.status = format!("诊断包已写入 {name}"),
                                Err(err) => app.status = format!("诊断包写入失败: {err}"),
                            }
                        }
                        Err(err) => app.status = format!("诊断包获取失败: {err}"),
                    },
                    KeyCode::Char('i') => app.begin_input(),
                    KeyCode::Char('y') | KeyCode::Char('n') if app.pending_approval.is_some() => {
                        if let Some(session) = app.pending_approval.clone() {
                            let approved = key.code == KeyCode::Char('y');
                            match client.emit_approval_resolved(&session, approved) {
                                Ok(_) => {
                                    app.status = if approved {
                                        "审批已通过".into()
                                    } else {
                                        "审批已拒绝".into()
                                    };
                                    app.needs_attention = false;
                                    app.pending_approval = None;
                                }
                                Err(err) => app.status = format!("审批提交失败: {err}"),
                            }
                        }
                    }
                    KeyCode::Char('n') => {
                        if let Err(err) = app.create_demo(client) {
                            app.status = format!("create failed: {err}");
                        }
                    }
                    KeyCode::Char('a') => {
                        let rows = client.agents().unwrap_or_default();
                        let rows = rows
                            .iter()
                            .map(|value| AgentRow {
                                id: value["id"].as_str().unwrap_or("?").to_string(),
                                program: value["program"].as_str().unwrap_or("").to_string(),
                                installed: value["installed"].as_bool().unwrap_or(false),
                                protocol: value["protocol"].as_str().unwrap_or("cli").to_string(),
                                version: value["version"].as_str().unwrap_or("").to_string(),
                                description: value["description"]
                                    .as_str()
                                    .unwrap_or("")
                                    .to_string(),
                            })
                            .collect();
                        app.open_agents(rows);
                        app.status = "选择 agent：↑/↓ 移动 · Enter 创建 · Esc 关闭".into();
                    }
                    KeyCode::Char('c') => {
                        if let Err(err) = app.create_claude(client) {
                            app.status = format!("Claude 会话创建失败: {err}");
                        }
                    }
                    KeyCode::Char('s') => {
                        if let Err(err) = app.send_ping(client) {
                            app.status = format!("send failed: {err}");
                        }
                    }
                    KeyCode::Char('r') if app.selected_interrupted() => {
                        if let Some(old_id) = app.active.clone() {
                            match client.resume(&old_id) {
                                Ok(new_id) => match client.list() {
                                    Ok(sessions) => {
                                        // 切换 active 后由主循环统一重新订阅新会话
                                        app.replace_sessions(sessions, &new_id);
                                        app.status = format!("已恢复会话 {old_id} → {new_id}");
                                    }
                                    Err(err) => app.status = format!("刷新列表失败: {err}"),
                                },
                                Err(err) => app.status = format!("恢复失败: {err}"),
                            }
                        }
                    }
                    KeyCode::Down | KeyCode::Char('j') => app.select_next(),
                    KeyCode::Up | KeyCode::Char('k') => app.select_prev(),
                    _ => {}
                }
            }
            if !app.running {
                break;
            }
        }
        Ok(())
    })();

    disable_raw_mode()?;
    crossterm::execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;
    result
}
