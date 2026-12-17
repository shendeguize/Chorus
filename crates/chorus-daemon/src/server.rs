//! 控制面实现：Unix socket 与 TCP 双传输，NDJSON 命令协议。
//!
//! 每条连接一个线程；`subscribe` 会把该连接**独占**用于事件推送（客户端应另开连接发命令）。

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::Arc;

use chorus_core::{CoreError, SessionManager};
use chorus_host::PtySpawn;
use serde_json::{Value, json};

use crate::auth::Auth;
use crate::plugins::PluginManager;
use crate::secrets::Secrets;

/// 监听端点信息（供 doctor 展示/校验）；随监听器逐个绑定更新。
static SERVER_INFO: std::sync::OnceLock<std::sync::Mutex<serde_json::Value>> =
    std::sync::OnceLock::new();

/// 成果计数缓存条目：(最后事件序号, 成果数, 上次解析时刻)。
type ResultsEntry = (u64, usize, std::time::Instant);

fn server_info() -> &'static std::sync::Mutex<serde_json::Value> {
    SERVER_INFO.get_or_init(|| std::sync::Mutex::new(serde_json::json!({})))
}

/// daemon 启动时间（用于 info.uptime_ms / started_ms）。
static SERVER_START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

fn server_uptime_ms() -> u64 {
    SERVER_START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_millis() as u64
}

/// 数据目录所在分区的可用字节数（非 Unix 返回 None）。
#[cfg(unix)]
fn disk_free_bytes(path: &std::path::Path) -> Option<u64> {
    let stat = rustix::fs::statvfs(path).ok()?;
    let fragment = if stat.f_frsize > 0 {
        stat.f_frsize
    } else {
        stat.f_bsize
    };
    Some(stat.f_bavail * fragment)
}

#[cfg(not(unix))]
fn disk_free_bytes(_path: &std::path::Path) -> Option<u64> {
    None
}

fn server_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn update_server_info(key: &str, value: serde_json::Value) {
    if let Ok(mut info) = server_info().lock() {
        info[key] = value;
    }
}

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut socket: Option<PathBuf> = None;
    let mut tcp: Option<String> = None;
    let mut bootstrap_token: Option<String> = None;
    let mut http: Option<String> = None;
    let mut ws: Option<String> = None;
    let mut plugin_pubkeys: Vec<String> = Vec::new();
    let mut sync_dir: Option<PathBuf> = None;
    let mut static_dir: Option<PathBuf> = None;
    let mut data_dir = PathBuf::from("./.chorus-data");
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--socket" => socket = Some(PathBuf::from(args.next().ok_or("--socket 需要参数")?)),
            "--tcp" => tcp = Some(args.next().ok_or("--tcp 需要参数")?),
            "--token" => bootstrap_token = Some(args.next().ok_or("--token 需要参数")?),
            "--http" => http = Some(args.next().ok_or("--http 需要参数")?),
            "--ws" => ws = Some(args.next().ok_or("--ws 需要参数")?),
            "--sync-dir" => {
                sync_dir = Some(PathBuf::from(args.next().ok_or("--sync-dir 需要参数")?))
            }
            "--static-dir" => {
                static_dir = Some(PathBuf::from(args.next().ok_or("--static-dir 需要参数")?))
            }
            "--plugin-pubkey" => {
                plugin_pubkeys.push(args.next().ok_or("--plugin-pubkey 需要参数")?)
            }
            "--data-dir" => data_dir = PathBuf::from(args.next().ok_or("--data-dir 需要参数")?),
            // --help / -h：新用户的第一步（此前直接报「未知参数」，连用法都看不到）
            "--help" | "-h" => {
                print!(
                    "chorus-daemon — Chorus 会话内核\n\
\n\
传输（至少指定一个）：\n\
  --socket <path>          Unix socket（本地壳用）\n\
  --tcp <addr>             TCP（远程壳用，需配合 --token）\n\
  --http <addr>            Web 壳的 HTTP 端口\n\
  --ws <addr>              Web 壳的 WebSocket 端口（页面/CLI 都连它）\n\
\n\
常用选项：\n\
  --token <token>          TCP/Web 的访问令牌。**自己设定任意字符串**，\n\
                           壳连接时用同一个值；不是自动生成的。\n\
                           例：--token mytoken 然后访问\n\
                           http://127.0.0.1:8080/?token=mytoken\n\
  --data-dir <path>        数据目录（默认 ~/.chorus/data）\n\
  --static-dir <path>      额外静态目录（文件服务用）\n\
  --plugin-pubkey <hex>    插件签名信任根（可多次）\n\
\n\
示例：\n\
  # 本地壳（CLI/TUI/桌面）\n\
  chorus-daemon --socket /tmp/chorus.sock &\n\
  chorus-cli --socket /tmp/chorus.sock list\n\
\n\
  # Web 壳\n\
  chorus-daemon --http 127.0.0.1:8080 --ws 127.0.0.1:8081 --token mytoken &\n\
  # 浏览器打开 http://127.0.0.1:8080/?token=mytoken\n"
                );
                std::process::exit(0);
            }
            other => return Err(format!("未知参数: {other}（--help 查看用法）").into()),
        }
    }
    if socket.is_none() && tcp.is_none() && http.is_none() && ws.is_none() {
        return Err("至少需要 --socket / --tcp / --http / --ws 之一".into());
    }
    update_server_info(
        "data_dir",
        serde_json::json!(data_dir.display().to_string()),
    );
    if let Some(path) = &socket {
        update_server_info("socket", serde_json::json!(path.display().to_string()));
    }
    if let Some(addr) = &tcp {
        update_server_info("tcp", serde_json::json!(addr));
    }
    if let Some(addr) = &http {
        update_server_info("http", serde_json::json!(addr));
    }
    if let Some(addr) = &ws {
        update_server_info("ws", serde_json::json!(addr));
    }

    // 记录启动时间，供 info.uptime_ms 使用（尽早初始化，避免首次查询为 0）
    SERVER_START.get_or_init(std::time::Instant::now);
    let manager = Arc::new(SessionManager::new(&data_dir)?);
    let auth = Arc::new(Auth::open(&data_dir)?);
    // 信任根：--plugin-pubkey（可重复）+ <data>/trusted-keys.txt（每行一个 hex，# 注释）
    let trust_path = data_dir.join("trusted-keys.txt");
    let trust_from_args = plugin_pubkeys.len();
    if let Ok(raw) = std::fs::read_to_string(&trust_path) {
        for line in raw.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            plugin_pubkeys.push(line.to_string());
        }
    }
    plugin_pubkeys.sort();
    plugin_pubkeys.dedup();
    update_server_info(
        "plugin_trust_sources",
        json!({
            "args": trust_from_args,
            "file": plugin_pubkeys.len().saturating_sub(trust_from_args),
            "total": plugin_pubkeys.len(),
        }),
    );
    let mut verifying_keys = Vec::new();
    for hex in &plugin_pubkeys {
        verifying_keys.push(
            chorus_plugin_host::signature::parse_public_key(hex)
                .map_err(|e| format!("插件信任根无效（{hex}）: {e}"))?,
        );
    }
    let plugins = Arc::new(PluginManager::load(
        &data_dir.join("plugins"),
        &verifying_keys,
    ));
    let secrets = Arc::new(Secrets::open(&data_dir)?);
    // 自动清理：日志总量超过 CHORUS_STORAGE_MAX_BYTES，或磁盘可用低于
    // CHORUS_DISK_MIN_FREE_MB 时，清理最旧的已退出会话
    let max_bytes_opt = std::env::var("CHORUS_STORAGE_MAX_BYTES")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| *value > 0);
    let min_free_mb_opt = std::env::var("CHORUS_DISK_MIN_FREE_MB")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| *value > 0);
    // 单独设 CHORUS_STORAGE_KEEP 也该启用自动清理：
    // 用户明确写了「保留 N 个」，却因为没同时设阈值而完全不生效（实测踩到）。
    let keep_opt = std::env::var("CHORUS_STORAGE_KEEP")
        .ok()
        .and_then(|value| value.parse::<usize>().ok());
    if max_bytes_opt.is_some() || min_free_mb_opt.is_some() || keep_opt.is_some() {
        let max_bytes = max_bytes_opt.unwrap_or(u64::MAX);
        let min_free_mb = min_free_mb_opt;
        let keep = keep_opt.unwrap_or(20);
        let interval_ms = std::env::var("CHORUS_STORAGE_INTERVAL_MS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .filter(|value| *value >= 50)
            .unwrap_or(60_000);
        let manager = Arc::clone(&manager);
        let data_dir_ref = data_dir.clone();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(std::time::Duration::from_millis(interval_ms));
                let Ok(stats) = manager.storage_stats() else {
                    continue;
                };
                let over_bytes = stats.total_bytes > max_bytes;
                let low_disk = min_free_mb
                    .and_then(|mb| {
                        disk_free_bytes(&data_dir_ref).map(|free| free < mb * 1024 * 1024)
                    })
                    .unwrap_or(false);
                if !over_bytes && !low_disk {
                    continue;
                }
                match manager.prune_exited_sessions(keep) {
                    Ok(removed) if removed > 0 => {
                        eprintln!(
                            "storage: auto-prune removed={removed} (over_bytes={over_bytes} low_disk={low_disk} limit={max_bytes} keep={keep})"
                        );
                    }
                    _ => {}
                }
            }
        });
    }
    if let Ok(interval_ms) = std::env::var("CHORUS_NET_SYNC_INTERVAL_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|v| *v >= 100)
        .ok_or(())
    {
        // 网络同步：定期把保险库密文 POST 给配置了地址的已配对设备
        let secrets = Arc::clone(&secrets);
        std::thread::spawn(move || {
            loop {
                for (peer, addr) in secrets.peers_with_addr() {
                    if addr.is_empty() {
                        continue;
                    }
                    let _ = secrets.push_sync(&peer, &addr);
                }
                // 轮换等事件要求尽快同步：短暂轮询，比 interval 更快响应
                for _ in 0..interval_ms / 100 {
                    if secrets.take_sync_request() {
                        for (peer, addr) in secrets.peers_with_addr() {
                            if !addr.is_empty() {
                                let _ = secrets.push_sync(&peer, &addr);
                            }
                        }
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
        });
    }
    if let Some(dir) = sync_dir {
        // 共享目录自动同步：定期把保险库导出给已配对设备，并导入发给自己的密文
        let secrets = Arc::clone(&secrets);
        let interval_ms = std::env::var("CHORUS_SYNC_INTERVAL_MS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|v| *v >= 100)
            .unwrap_or(2000);
        std::thread::spawn(move || {
            loop {
                let _ = secrets.sync_once(&dir);
                std::thread::sleep(std::time::Duration::from_millis(interval_ms));
            }
        });
    }
    if let Some(token) = &bootstrap_token {
        auth.add(token)?;
    }
    let mut threads = Vec::new();

    if let Some(path) = socket {
        if path.exists() {
            std::fs::remove_file(&path)?;
        }
        let listener = std::os::unix::net::UnixListener::bind(&path)?;
        // 本地 socket 视为可信，但只允许属主读写
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        }
        // 启动行用容错写：父进程若不再读 stdout，不能让 daemon 因 EPIPE 退出
        let mut stdout = std::io::stdout();
        let _ = writeln!(stdout, "READY {}", path.display());
        let _ = stdout.flush();
        let manager = Arc::clone(&manager);
        let auth_for_unix = Arc::clone(&auth);
        let plugins_for_unix = Arc::clone(&plugins);
        let secrets_for_unix = Arc::clone(&secrets);
        threads.push(std::thread::spawn(move || {
            for stream in listener.incoming() {
                match stream {
                    Ok(stream) => {
                        let manager = Arc::clone(&manager);
                        let auth = Arc::clone(&auth_for_unix);
                        let plugins = Arc::clone(&plugins_for_unix);
                        let secrets = Arc::clone(&secrets_for_unix);
                        std::thread::spawn(move || {
                            handle(stream, manager, auth, plugins, secrets, false)
                        });
                    }
                    Err(err) => eprintln!("unix accept error: {err}"),
                }
            }
        }));
    }

    if let Some(addr) = tcp {
        let listener = TcpListener::bind(&addr)?;
        let local = listener.local_addr()?;
        // 启动行用容错写：父进程若不再读 stdout，不能让 daemon 因 EPIPE 退出
        let mut stdout = std::io::stdout();
        let _ = writeln!(stdout, "READY {local}");
        update_server_info("tcp", serde_json::json!(local.to_string()));
        let code = auth.new_pairing_code()?;
        let _ = writeln!(stdout, "PAIRING {code}");
        let _ = writeln!(
            stdout,
            "INFO devices={} plugins={}",
            auth.device_count(),
            plugins.ready_count()
        );
        let _ = stdout.flush();
        let manager = Arc::clone(&manager);
        let auth_for_tcp = Arc::clone(&auth);
        let plugins_for_tcp = Arc::clone(&plugins);
        let secrets_for_tcp = Arc::clone(&secrets);
        threads.push(std::thread::spawn(move || {
            for stream in listener.incoming() {
                match stream {
                    Ok(stream) => {
                        stream.set_nodelay(true).ok();
                        let manager = Arc::clone(&manager);
                        let auth = Arc::clone(&auth_for_tcp);
                        let plugins = Arc::clone(&plugins_for_tcp);
                        let secrets = Arc::clone(&secrets_for_tcp);
                        std::thread::spawn(move || {
                            handle(stream, manager, auth, plugins, secrets, true)
                        });
                    }
                    Err(err) => eprintln!("tcp accept error: {err}"),
                }
            }
        }));
    }

    // Web 壳：WS 端点 + 静态页面（页面里注入 WS 地址）
    let mut ws_url = String::new();
    if let Some(addr) = ws {
        let listener = TcpListener::bind(&addr)?;
        let local = listener.local_addr()?;
        ws_url = format!("ws://{local}");
        update_server_info("ws", serde_json::json!(ws_url.clone()));
        let mut stdout = std::io::stdout();
        let _ = writeln!(stdout, "READY {ws_url}");
        let _ = stdout.flush();
        let manager = Arc::clone(&manager);
        let auth = Arc::clone(&auth);
        let plugins = Arc::clone(&plugins);
        let secrets_for_ws = Arc::clone(&secrets);
        threads.push(std::thread::spawn(move || {
            for stream in listener.incoming() {
                match stream {
                    Ok(stream) => {
                        let manager = Arc::clone(&manager);
                        let auth = Arc::clone(&auth);
                        let plugins = Arc::clone(&plugins);
                        let secrets = Arc::clone(&secrets_for_ws);
                        std::thread::spawn(move || {
                            crate::web::handle_ws(stream, manager, auth, plugins, secrets)
                        });
                    }
                    Err(err) => eprintln!("ws accept error: {err}"),
                }
            }
        }));
    }

    if let Some(addr) = http {
        let listener = TcpListener::bind(&addr)?;
        let local = listener.local_addr()?;
        let mut stdout = std::io::stdout();
        let _ = writeln!(stdout, "READY http://{local}/");
        update_server_info("http", serde_json::json!(format!("http://{local}/")));
        let _ = stdout.flush();
        let ws_url = ws_url.clone();
        let secrets_http = Arc::clone(&secrets);
        let static_dir = Arc::new(static_dir.clone());
        threads.push(std::thread::spawn(move || {
            for stream in listener.incoming() {
                match stream {
                    Ok(stream) => {
                        let ws_url = ws_url.clone();
                        let secrets = Arc::clone(&secrets_http);
                        let static_dir = Arc::clone(&static_dir);
                        std::thread::spawn(move || {
                            crate::web::handle_http(stream, ws_url, secrets, static_dir)
                        });
                    }
                    Err(err) => eprintln!("http accept error: {err}"),
                }
            }
        }));
    }

    for thread in threads {
        let _ = thread.join();
    }
    Ok(())
}

fn read_line<S: Read>(stream: &mut S, buf: &mut Vec<u8>) -> std::io::Result<Option<String>> {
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

fn send<S: Write>(stream: &mut S, value: &Value) -> std::io::Result<()> {
    writeln!(stream, "{value}")?;
    stream.flush()
}

fn error_json(err: &CoreError) -> Value {
    json!({"ok": false, "error": err.to_string()})
}

/// 命令执行结果：普通回复，或订阅（先回放，再持续推送事件）。
pub(crate) enum Outcome {
    /// 单条 JSON 回复。
    Reply(Value),
    /// 订阅：回复里带回放，`events` 持续产出后续事件。
    Stream {
        reply: Value,
        events: std::sync::mpsc::Receiver<chorus_proto::EventRecord>,
    },
}
/// 执行一条命令（socket 与 WebSocket 共用）。
/// 配置项快照：环境变量原始值、生效值、默认值与合法性（供 doctor/diagnostics 复用）。
fn config_report() -> Value {
    let specs: [(&str, u64, Option<u64>); 7] = [
        ("CHORUS_SESSION_RETENTION", 0, None),
        (
            "CHORUS_AUDIT_MAX_BYTES",
            1,
            Some(chorus_core::audit::DEFAULT_MAX_BYTES),
        ),
        ("CHORUS_STORAGE_MAX_BYTES", 1, Some(0)),
        ("CHORUS_STORAGE_KEEP", 0, Some(20)),
        ("CHORUS_STORAGE_INTERVAL_MS", 50, Some(60_000)),
        ("CHORUS_NET_SYNC_INTERVAL_MS", 100, None),
        ("CHORUS_DISK_MIN_FREE_MB", 1, Some(0)),
    ];
    let mut entries: Vec<Value> = Vec::new();
    let mut invalid: Vec<String> = Vec::new();
    let mut effective: Vec<String> = Vec::new();
    for (name, min, default) in specs {
        let raw = std::env::var(name).ok();
        let parsed = raw
            .as_deref()
            .and_then(|value| value.trim().parse::<u64>().ok());
        let valid = parsed.is_some_and(|value| value >= min);
        if let Some(raw) = raw.as_deref() {
            if valid {
                effective.push(format!("{name}={}", parsed.unwrap_or(0)));
            } else {
                invalid.push(format!("{name}={raw:?}"));
            }
        }
        entries.push(json!({
            "name": name,
            "raw": raw,
            "value": parsed.filter(|value| *value >= min),
            "default": default,
            "min": min,
            "valid": raw.is_none() || valid,
            // 这些开关都在 daemon 启动时读取，修改后需重启才生效
            "restart_required": true,
        }));
    }
    json!({
        "entries": entries,
        "effective": effective,
        "invalid": invalid,
    })
}

fn doctor_report(manager: &SessionManager, plugins: &PluginManager, secrets: &Secrets) -> Value {
    let data_dir = manager.log().dir().to_path_buf();
    let mut checks: Vec<Value> = Vec::new();
    let mut push = |name: &str, status: &str, detail: String| {
        checks.push(json!({"name": name, "status": status, "detail": detail}));
    };

    // 数据目录可写
    let probe = data_dir.join(".doctor-write-test");
    match std::fs::write(&probe, b"ok") {
        Ok(()) => {
            let _ = std::fs::remove_file(&probe);
            push("data_dir_writable", "ok", data_dir.display().to_string());
        }
        Err(err) => push("data_dir_writable", "fail", err.to_string()),
    }

    // 存储水位
    match manager.storage_stats() {
        Ok(stats) => {
            let limit = std::env::var("CHORUS_STORAGE_MAX_BYTES")
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or(0);
            let detail = format!(
                "sessions={} bytes={} live={} exited={}",
                stats.sessions, stats.total_bytes, stats.live, stats.exited
            );
            if limit > 0 && stats.total_bytes > limit {
                // 超限时先看「还能不能清」：已退出的会话数 ≤ 保留下限时，
                // 自动清理已经无能为力 —— 只报「超过上限」会让用户以为系统坏了
                // （实测 keep=2 且只剩 2 个已退出会话时，warn 一直在但无法改善）。
                let keep = std::env::var("CHORUS_STORAGE_KEEP")
                    .ok()
                    .and_then(|value| value.parse::<u64>().ok())
                    .unwrap_or(20) as u64;
                let exited = stats.exited as u64;
                if exited <= keep {
                    push(
                        "storage",
                        "warn",
                        format!(
                            "{detail} 超过上限 {limit}，但已退出会话数（{exited}）未超过保留下限 {keep}，                             需调小 CHORUS_STORAGE_KEEP 或手动 prune"
                        ),
                    );
                } else {
                    push("storage", "warn", format!("{detail} 超过上限 {limit}"));
                }
            } else {
                push("storage", "ok", detail);
            }
        }
        Err(err) => push("storage", "fail", err.to_string()),
    }

    // 配置项生效情况：合法值与非法值一并报告，便于发现拼写/范围错误
    {
        let config = config_report();
        let invalid: Vec<String> = config["invalid"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let effective: Vec<String> = config["effective"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        if invalid.is_empty() {
            push(
                "config",
                "ok",
                if effective.is_empty() {
                    "全部使用默认值".to_string()
                } else {
                    format!("已设置: {}", effective.join(" "))
                },
            );
        } else {
            push("config", "warn", format!("非法配置: {}", invalid.join(" ")));
        }
    }

    // 审计上限配置
    let audit_limit = std::env::var("CHORUS_AUDIT_MAX_BYTES")
        .ok()
        .map(|value| value.parse::<u64>())
        .transpose();
    match audit_limit {
        Ok(value) => push(
            "audit_limit",
            "ok",
            format!("{}", value.unwrap_or(chorus_core::audit::DEFAULT_MAX_BYTES)),
        ),
        Err(_) => push("audit_limit", "warn", "CHORUS_AUDIT_MAX_BYTES 非法".into()),
    }

    // 磁盘剩余空间：数据目录所在分区不足 256MiB 时告警
    match disk_free_bytes(manager.log().dir()) {
        Some(free) => {
            let limit = 256 * 1024 * 1024;
            let detail = format!("free={}", chorus_proto::human_bytes(free));
            if free < limit {
                push("disk_space", "warn", format!("{detail}（低于 256 MiB）"));
            } else {
                push("disk_space", "ok", detail);
            }
        }
        None => push("disk_space", "warn", "无法读取分区信息".into()),
    }

    // 监听端点与 socket 权限
    let info = server_info()
        .lock()
        .map(|info| info.clone())
        .unwrap_or_else(|_| json!({}));
    let endpoints: Vec<String> = ["socket", "tcp", "http", "ws"]
        .iter()
        .filter_map(|key| {
            info.get(*key)
                .and_then(Value::as_str)
                .map(|value| format!("{key}={value}"))
        })
        .collect();
    #[cfg(unix)]
    let mut socket_mode_warn = false;
    #[cfg(unix)]
    if let Some(socket_path) = info.get("socket").and_then(Value::as_str) {
        use std::os::unix::fs::PermissionsExt;
        match std::fs::metadata(socket_path) {
            Ok(meta) => {
                let mode = meta.permissions().mode() & 0o777;
                if mode != 0o600 {
                    socket_mode_warn = true;
                }
            }
            Err(err) => push("server", "warn", format!("socket 不可访问: {err}")),
        }
    }
    #[cfg(unix)]
    if socket_mode_warn {
        push(
            "server",
            "warn",
            format!("监听端点: {}（socket 权限非 0600）", endpoints.join(" ")),
        );
    } else {
        push(
            "server",
            if endpoints.is_empty() { "warn" } else { "ok" },
            if endpoints.is_empty() {
                "未记录监听端点".to_string()
            } else {
                format!("监听端点: {}", endpoints.join(" "))
            },
        );
    }
    #[cfg(not(unix))]
    push(
        "server",
        if endpoints.is_empty() { "warn" } else { "ok" },
        format!("监听端点: {}", endpoints.join(" ")),
    );

    // 会话日志健康：逐个回放，检测损坏帧（尾部残帧可容忍）
    let log_ids = manager.log().session_ids();
    let mut corrupt: Vec<String> = Vec::new();
    let mut decoded = 0usize;
    for id in log_ids.iter().take(200) {
        match manager.log().replay(id, 0) {
            Ok(_) => decoded += 1,
            Err(_) => corrupt.push(id.clone()),
        }
    }
    if corrupt.is_empty() {
        push(
            "session_logs",
            "ok",
            format!("logs={} decoded={decoded}", log_ids.len()),
        );
    } else {
        push(
            "session_logs",
            "warn",
            format!(
                "logs={} decoded={decoded} corrupt={} ({})",
                log_ids.len(),
                corrupt.len(),
                corrupt.join(",")
            ),
        );
    }

    // 插件：信任根数量与审计条目
    let plugin_count = plugins.audit(usize::MAX).len();
    let trust_roots = plugins.trust_roots();
    // **插件是可选能力**：一个新机器上没有任何插件目录时，「无审计条目、无信任根」
    // 是正常态。v0.9.170 实测：fresh daemon 的第一次 doctor 必然报 2 条 warn
    // （plugins + plugin_trust），新用户会以为环境坏了。
    // 现在按「是否装了插件」分叉：没装 → ok 并注明「可选」；装了但无信任根 → 仍 warn。
    let plugin_entries = plugins.list().len();
    if plugin_entries == 0 {
        push(
            "plugins",
            "ok",
            format!("未安装插件（可选）；audit_entries={plugin_count} trust_roots={trust_roots}"),
        );
    } else {
        push(
            "plugins",
            if plugin_count == 0 { "warn" } else { "ok" },
            format!("audit_entries={plugin_count} trust_roots={trust_roots}"),
        );
    }
    let trust_sources = server_info()
        .lock()
        .map(|info| {
            info.get("plugin_trust_sources")
                .cloned()
                .unwrap_or_default()
        })
        .unwrap_or_default();
    let args_count = trust_sources
        .get("args")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let file_count = trust_sources
        .get("file")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if plugin_entries == 0 {
        push(
            "plugin_trust",
            "ok",
            "未安装插件，无需签名信任根（--plugin-pubkey / trusted-keys.txt）".into(),
        );
    } else {
        push(
            "plugin_trust",
            if trust_roots == 0 { "warn" } else { "ok" },
            if trust_roots == 0 {
                "未配置插件签名信任根（--plugin-pubkey / trusted-keys.txt）".into()
            } else {
                format!(
                    "trust_roots={trust_roots}（--plugin-pubkey: {args_count} · trusted-keys.txt: {file_count}）"
                )
            },
        );
    }

    // 保险库
    match secrets.status() {
        Ok((version, count)) => {
            let conflicts = secrets.conflicts();
            push(
                "vault",
                if conflicts > 0 { "warn" } else { "ok" },
                format!(
                    "version={version} count={count} conflicts={conflicts} epoch={}",
                    secrets.key_epoch()
                ),
            );
        }
        Err(err) => push("vault", "fail", err.to_string()),
    }

    let failed = checks
        .iter()
        .any(|check| check.get("status").and_then(Value::as_str) == Some("fail"));
    json!({
        "ok": !failed,
        "version": env!("CARGO_PKG_VERSION"),
        "proto": chorus_proto::PROTO_MAJOR,
        "checks": checks,
    })
}

/// 为会话创建独立 git worktree：`<repo>/.chorus/worktrees/<agent>-<rand>`。
///
/// 要求 workspace 是 git 仓库（含 .git）；非仓库时返回错误，由调用方透传给用户。
fn create_worktree(
    workspace: &str,
    agent: &str,
) -> Result<std::path::PathBuf, Box<dyn std::error::Error>> {
    let repo = std::path::Path::new(workspace);
    if !repo.join(".git").exists() && !repo.join("../.git").exists() {
        return Err(format!("{} 不是 git 仓库根目录", repo.display()).into());
    }
    let repo = repo.canonicalize()?;
    let safe_agent: String = agent
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
        .collect();
    let suffix = server_now_ms();
    let chorus_dir = repo.join(".chorus");
    let base = chorus_dir.join("worktrees");
    std::fs::create_dir_all(&base)?;
    // 让主仓库忽略 .chorus/：否则会话的 worktree 会被误当作未跟踪文件
    let ignore = chorus_dir.join(".gitignore");
    if !ignore.exists() {
        let _ = std::fs::write(&ignore, "worktrees/\n");
    }
    let path = base.join(format!("{safe_agent}-{suffix}"));
    // 用 HEAD 建 detached worktree（不占用分支名，多个 agent 可并行）
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(&repo)
        .arg("worktree")
        .arg("add")
        .arg("--detach")
        .arg(&path)
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "git worktree add 失败: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )
        .into());
    }
    Ok(path)
}

/// 记录一条安全审计（策略/密钥/凭据等敏感操作）。
///
/// 插件加载的审计原本只覆盖插件；策略变更这类更需要留痕的动作此前**完全没有记录**，
/// 导致审计面板对大多数人永远是空的。
fn record_security_audit(data_dir: &std::path::Path, source: &str, action: &str, detail: &str) {
    let ts_ms = server_now_ms();
    // 字段约定与 policy / vault 审计一致：action 只放动作名，其余进 detail。
    // 把 "allow workspace=/tmp" 塞进 action 会让跨壳比对不一致（实测被 E2E 抓到）。
    let record = serde_json::json!({
        "ts_ms": ts_ms,
        "source": source,
        "action": action,
        "detail": detail,
    });
    crate::plugins::append_audit(&data_dir.join("audit.log"), &[record]);
}

/// 取某会话的 worktree 路径（从持久化的 meta 里读）。
fn worktree_path_of(manager: &SessionManager, session: &str) -> Option<String> {
    let dir = manager.log().dir().to_path_buf();
    let raw = std::fs::read_to_string(dir.join(format!("{session}.meta.json"))).ok()?;
    let value: Value = serde_json::from_str(&raw).ok()?;
    value
        .get("worktree")
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|path| std::path::Path::new(path).exists())
}

/// 校验命令的执行结果。
struct VerifyOutcome {
    success: bool,
    /// 供 UI 展示的一行摘要（成功取末尾一行，失败取关键错误）。
    summary: String,
}

/// 在仓库里执行校验命令（如 `cargo test`、`npm test`）。
///
/// 合并后跑一次，失败则由调用方回滚 —— 这类「git 无冲突但语义冲突」的问题
/// 只能靠项目自己的测试发现。
fn run_verify(
    repo: &std::path::Path,
    command: &str,
) -> Result<VerifyOutcome, Box<dyn std::error::Error>> {
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
    let output = std::process::Command::new(&shell)
        .arg("-lc")
        .arg(command)
        .current_dir(repo)
        .output()?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let success = output.status.success();
    // 摘要：取最后一条非空行（测试工具通常把结论放最后）
    let summary = if success {
        stdout
            .lines()
            .chain(stderr.lines())
            .rfind(|line| !line.trim().is_empty())
            .unwrap_or("校验命令成功")
            .trim()
            .chars()
            .take(200)
            .collect()
    } else {
        // 区分「校验命令本身不存在」与「校验真的失败」：
        // 两者退出码都非 0，但含义完全不同 —— 前者是命令写错（exit 127 或
        // "command not found"），后者才是代码有问题（实测：在非 Rust 项目里
        // 写 `cargo test` 会一直回滚，而提示只说「返回非 0」，用户无从判断）。
        let missing_cmd = output.status.code() == Some(127)
            || stderr.to_lowercase().contains("command not found")
            || stderr.to_lowercase().contains("not found");
        if missing_cmd {
            format!("校验命令无法执行（命令不存在或不在 PATH 中）：{}", command)
        } else {
            stderr
                .lines()
                .chain(stdout.lines())
                .find(|line| {
                    let lower = line.to_lowercase();
                    lower.contains("error") || lower.contains("failed") || lower.contains("失败")
                })
                .unwrap_or("校验命令返回非 0")
                .trim()
                .chars()
                .take(200)
                .collect()
        }
    };
    Ok(VerifyOutcome { success, summary })
}

/// 合并校验失败时把主仓库恢复到合并前的状态。
///
/// `merge_worktree` 用 `cherry-pick --no-commit` 把改动放进暂存区，
/// 因此回滚 = `reset --hard HEAD` + 清理未跟踪文件。
fn rollback_merge(repo: &std::path::Path, worktree: &str) -> String {
    let status = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .arg("reset")
        .arg("--hard")
        .arg("HEAD")
        .output();
    match status {
        Ok(out) if out.status.success() => {
            // worktree 内的改动保留（那是 agent 的产出，回滚主仓库不影响它）
            format!("主仓库已恢复到合并前（worktree 改动保留在 {worktree}）")
        }
        Ok(out) => format!("回滚失败: {}", String::from_utf8_lossy(&out.stderr).trim()),
        Err(err) => format!("回滚失败: {err}"),
    }
}

/// worktree 相对主仓库的改动摘要（供合并前预览）。
#[derive(Debug, Default)]
struct WorktreeChanges {
    /// 改动的文件数。
    files: usize,
    /// 新增/删除行数（`git diff --shortstat` 摘要）。
    shortstat: String,
    /// 逐文件状态（`git status --porcelain` 的首行若干条）。
    entries: Vec<String>,
}

/// 读取 worktree 的未提交改动（agent 通常直接在 worktree 里改文件，不 commit）。
fn worktree_changes(path: &std::path::Path) -> Result<WorktreeChanges, Box<dyn std::error::Error>> {
    let status = std::process::Command::new("git")
        .arg("-C")
        .arg(path)
        .arg("status")
        .arg("--porcelain")
        .output()?;
    if !status.status.success() {
        return Err(format!(
            "git status 失败: {}",
            String::from_utf8_lossy(&status.stderr).trim()
        )
        .into());
    }
    let text = String::from_utf8_lossy(&status.stdout).to_string();
    let entries: Vec<String> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(str::to_string)
        .collect();
    let shortstat = std::process::Command::new("git")
        .arg("-C")
        .arg(path)
        .arg("diff")
        .arg("HEAD")
        .arg("--shortstat")
        .output()
        .ok()
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .unwrap_or_default();
    Ok(WorktreeChanges {
        files: entries.len(),
        shortstat,
        entries,
    })
}

/// 把 worktree 的改动合并回主仓库分支。
///
/// 安全策略（宁可不合并，也不破坏主仓库）：
/// 1. 先要求 worktree 自身 `git apply --check` 通过（没有冲突标记）
/// 2. 用 `git stash create` + `git merge --no-commit --no-ff` 的方式**不产生 commit**，
///    失败则 `git merge --abort` 完全回滚
/// 3. 主仓库有未提交改动时直接拒绝（避免把用户正在做的事卷进来）
fn merge_worktree(
    repo: &std::path::Path,
    worktree: &std::path::Path,
    take_theirs: bool,
) -> Result<String, Box<dyn std::error::Error>> {
    // 主仓库必须干净：否则合并冲突难以区分责任
    let main_status = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .arg("status")
        .arg("--porcelain")
        .output()?;
    let dirty: Vec<String> = String::from_utf8_lossy(&main_status.stdout)
        .lines()
        .filter(|line| !line.trim().is_empty() && !line.contains(".chorus/"))
        .map(str::to_string)
        .collect();
    // 只拒绝「用户自己正在做的事」；**上次合并留下的暂存改动**不该挡住下一次合并。
    //
    // 并行工作流实测：两个 agent 在各自 worktree 改不同函数，合并 A 后主仓库变成
    // `M  app.py`（已暂存），合并 B 就被这条检查挡住 —— 而 git 本身完全支持
    // 在已暂存改动上继续 merge（`merge --no-commit` 会同时保留两处改动）。
    // porcelain 首列非空 = 已暂存；第二列非空 = 未暂存（工作区改动）。
    let blocking: Vec<&String> = dirty
        .iter()
        .filter(|line| {
            if line.starts_with("??") {
                return true; // 未跟踪文件：可能是用户新写的
            }
            // porcelain: 第一列=暂存区, 第二列=工作区
            // 只有工作区还有改动才挡（第二列非空）
            line.chars().nth(1).map(|c| c != ' ').unwrap_or(false)
        })
        .collect();
    if !blocking.is_empty() {
        return Err(format!(
            "主仓库有未提交改动，拒绝合并（请先提交或暂存）：{}",
            blocking.first().map(|s| s.as_str()).unwrap_or_default()
        )
        .into());
    }
    // 把 worktree 的改动做成一个临时 commit，再 cherry-pick 到主仓库。
    // 注意：必须排除 `.chorus/`（内含 worktree 自身，误提交会变成嵌套仓库）。
    let add = std::process::Command::new("git")
        .arg("-C")
        .arg(worktree)
        .arg("add")
        .arg("-A")
        .arg("--")
        .arg(".")
        .arg(":(exclude).chorus")
        .output()?;
    if !add.status.success() {
        return Err(format!(
            "git add 失败: {}",
            String::from_utf8_lossy(&add.stderr).trim()
        )
        .into());
    }
    let commit = std::process::Command::new("git")
        .arg("-C")
        .arg(worktree)
        .arg("commit")
        .arg("-m")
        .arg("chorus: worktree changes")
        .output()?;
    if !commit.status.success() {
        // 「nothing to commit」有时写在 stdout（实测 detached worktree 就是这样），
        // 只查 stderr 会把「无需合并」误报成失败。
        let stderr = String::from_utf8_lossy(&commit.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&commit.stdout).trim().to_string();
        let combined = format!("{stdout}\n{stderr}");
        if combined.contains("nothing to commit")
            || combined.contains("无文件要提交")
            || combined.contains("working tree clean")
        {
            return Ok("worktree 没有改动，无需合并".to_string());
        }
        return Err(format!("git commit 失败: {combined}").into());
    }
    let rev = std::process::Command::new("git")
        .arg("-C")
        .arg(worktree)
        .arg("rev-parse")
        .arg("HEAD")
        .output()?;
    let sha = String::from_utf8_lossy(&rev.stdout).trim().to_string();
    // 冲突回滚需要知道「合并前的状态」：用 stash 记录当前工作区+暂存区快照。
    // 这样冲突时只撤销本次 cherry-pick，不会把之前已合并的成果一起抹掉。
    let stash_snapshot: Option<String> = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .arg("stash")
        .arg("create")
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string());
    // cherry-pick 到主仓库；冲突则 abort 回滚
    let pick = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .arg("cherry-pick")
        .arg("--no-commit")
        .arg(&sha)
        .output()?;
    if !pick.status.success() && take_theirs {
        // 「以这个 agent 的版本为准」：放弃 cherry-pick，直接把 worktree 里
        // 改动过的文件整体拷到主仓库。冲突场景下这是最直接的出路。
        let _ = std::process::Command::new("git")
            .arg("-C")
            .arg(repo)
            .arg("cherry-pick")
            .arg("--abort")
            .output();
        let _ = std::process::Command::new("git")
            .arg("-C")
            .arg(repo)
            .arg("reset")
            .arg("--hard")
            .arg("HEAD")
            .output();
        if let Some(snapshot) = stash_snapshot.as_deref()
            && !snapshot.is_empty()
        {
            let _ = std::process::Command::new("git")
                .arg("-C")
                .arg(repo)
                .arg("stash")
                .arg("apply")
                .arg("--index")
                .arg(snapshot)
                .output();
        }
        // 用 worktree 的文件覆盖主仓库。
        // 差异要拿 `diff --name-only`（相对主仓库 HEAD）：
        // worktree 的改动此时已经 commit 成了快照，`status --porcelain` 是空的
        // （实测拿到 0 个文件，等于什么都没覆盖）。
        // worktree 的 commit 父节点在主仓库历史里；用它的 parent 与 worktree 对比。
        let parent = std::process::Command::new("git")
            .arg("-C")
            .arg(worktree)
            .arg("rev-parse")
            .arg(format!("{sha}^"))
            .output()
            .ok()
            .filter(|out| out.status.success())
            .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
            .unwrap_or_default();
        let changed = if parent.is_empty() {
            std::process::Command::new("git")
                .arg("-C")
                .arg(worktree)
                .arg("show")
                .arg("--name-only")
                .arg("--pretty=format:")
                .arg(&sha)
                .output()?
        } else {
            std::process::Command::new("git")
                .arg("-C")
                .arg(worktree)
                .arg("diff")
                .arg("--name-only")
                .arg(&parent)
                .arg(&sha)
                .output()?
        };
        let mut taken = 0usize;
        for rel in String::from_utf8_lossy(&changed.stdout).lines() {
            let rel = rel.trim();
            if rel.is_empty() || rel.contains(".chorus") {
                continue;
            }
            let src = worktree.join(rel);
            let dst = repo.join(rel);
            if src.is_file() {
                if let Some(parent) = dst.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                if std::fs::copy(&src, &dst).is_ok() {
                    let _ = std::process::Command::new("git")
                        .arg("-C")
                        .arg(repo)
                        .arg("add")
                        .arg("--")
                        .arg(rel)
                        .output();
                    taken += 1;
                }
            }
        }
        return Ok(format!(
            "已用 worktree 版本覆盖主仓库 {taken} 个文件（冲突放弃，改动已暂存）"
        ));
    }
    if !pick.status.success() {
        let _ = std::process::Command::new("git")
            .arg("-C")
            .arg(repo)
            .arg("cherry-pick")
            .arg("--abort")
            .output();
        // 只回滚**本次**cherry-pick 造成的改动。
        //
        // 原先用 `reset --hard`：实测两个 agent 改同一行时，冲突回滚会把
        // **之前已合并的另一个 agent 的成果一起抹掉**（A 已合并的 2.0 被退回 1.0），
        // 属于数据丢失。改用 stash 快照恢复（保留工作区与暂存区）。
        if let Some(snapshot) = stash_snapshot.as_deref() {
            let _ = std::process::Command::new("git")
                .arg("-C")
                .arg(repo)
                .arg("reset")
                .arg("--hard")
                .arg("HEAD")
                .output();
            if !snapshot.is_empty() {
                let _ = std::process::Command::new("git")
                    .arg("-C")
                    .arg(repo)
                    .arg("stash")
                    .arg("apply")
                    .arg("--index")
                    .arg(snapshot)
                    .output();
            }
        } else {
            let _ = std::process::Command::new("git")
                .arg("-C")
                .arg(repo)
                .arg("reset")
                .arg("--hard")
                .output();
        }
        // 冲突后主仓库已精确回滚（只撤销本次），worktree 里的成果完好。
        // 必须告诉用户「接下来能做什么」——只说「冲突了」等于把人卡死。
        let main_now = std::process::Command::new("git")
            .arg("-C")
            .arg(repo)
            .arg("status")
            .arg("--porcelain")
            .output()
            .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
            .unwrap_or_default();
        let pending = if main_now.is_empty() {
            "主仓库当前无未提交改动".to_string()
        } else {
            format!(
                "主仓库仍有已暂存的先前合并：{}",
                main_now.lines().next().unwrap_or("")
            )
        };
        return Err(format!(
            "合并冲突，已回滚本次合并（{pending}）。\n\
             worktree 里的改动完好保留在 `{}`，可任选其一：\n\
             1) 在该 worktree 里手动对齐主仓库后重新合并（推荐，成果不丢）\n\
             2) 用 `worktree-status <会话id>` 查看差异，再决定取舍\n\
             3) 直接接受该 worktree 的版本：在 worktree 里 commit 后用 git 合并\n\
             原始错误：{}",
            worktree.display(),
            String::from_utf8_lossy(&pick.stderr)
                .trim()
                .lines()
                .next()
                .unwrap_or("")
        )
        .into());
    }
    Ok(format!("已合并 {sha}（改动已暂存到主仓库，未自动提交）"))
}

/// 生成会话成果 HTML（分享链接/导出共用）。
fn session_report_html(
    manager: &SessionManager,
    session: &str,
    tail_bytes: usize,
) -> Result<String, chorus_core::CoreError> {
    let snapshot = manager.snapshot(session, tail_bytes)?;
    let mut emulator = chorus_term::Emulator::new(40, 160);
    let _ = emulator.feed(snapshot.tail.as_bytes());
    let blocks = chorus_core::report::parse_blocks(&emulator.screen_text());
    // 统一走 report::session_state_label —— 原来这里漏了 interrupted 分支，
    // 把「daemon 重启后待恢复」的会话写成「运行中」，与桌面/TUI 显示矛盾。
    let state = chorus_core::report::session_state_label(snapshot.exit_code, snapshot.interrupted);
    let meta = chorus_core::report::SessionMeta {
        id: &snapshot.id,
        agent: &snapshot.agent,
        workspace: &snapshot.workspace,
        state: &state,
    };
    let generated_at = chorus_core::report::format_timestamp(server_now_ms() / 1000);
    Ok(chorus_core::report::results_html(
        &meta,
        &blocks,
        &generated_at,
    ))
}

pub(crate) fn execute(
    request: &Value,
    manager: &SessionManager,
    auth: &Auth,
    plugins: &PluginManager,
    secrets: &Secrets,
    authed: &mut bool,
    require_auth: bool,
) -> Outcome {
    let cmd = request.get("cmd").and_then(Value::as_str).unwrap_or("");
    let unauthorized = || Outcome::Reply(json!({"ok": false, "error": "unauthorized"}));
    if require_auth && !*authed && cmd != "hello" && cmd != "pair" {
        return unauthorized();
    }
    match cmd {
        "hello" => {
            let token = request.get("token").and_then(Value::as_str).unwrap_or("");
            if auth.verify(token) {
                *authed = true;
                Outcome::Reply(json!({"ok": true, "authenticated": true}))
            } else {
                unauthorized()
            }
        }
        "pair" => {
            let code = request.get("code").and_then(Value::as_str).unwrap_or("");
            let name = request
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("device");
            match auth.pair(code, name) {
                Ok(token) => {
                    *authed = true;
                    Outcome::Reply(json!({"ok": true, "token": token}))
                }
                Err(err) => Outcome::Reply(json!({"ok": false, "error": err.to_string()})),
            }
        }
        "ping" => Outcome::Reply(json!({"ok": true})),
        "create" => {
            // agent 在目录中但未安装时给出明确错误（而不是静默 fallback 到 sh）
            if let Some(agent_id) = request.get("agent").and_then(Value::as_str) {
                if agent_id != "shell" && agent_id != "unknown" {
                    let known = chorus_plugins_official::agents::catalog()
                        .into_iter()
                        .find(|adapter| adapter.id() == agent_id);
                    if let Some(adapter) = known {
                        if !adapter.detect().installed {
                            // 错误提示必须能直接指导下一步。新用户第一次用最常见的失败就是
                            // 「agent 没装」，只回一句「未安装」等于把人挡在门外：
                            // 不知道该装什么、还有哪些可选、能不能先不装就验证链路。
                            let installed: Vec<String> = chorus_plugins_official::agents::catalog()
                                .into_iter()
                                .filter(|a| a.detect().installed)
                                .map(|a| a.id().to_string())
                                .collect();
                            let available = if installed.is_empty() {
                                "（本机当前没有任何 agent 视为已安装）".to_string()
                            } else {
                                installed.join(" / ")
                            };
                            return Outcome::Reply(json!({
                                "ok": false,
                                "error": format!(
                                    "agent 未安装: {agent}（program={program}）\n\
                                     建议：\n\
                                     1) 先装好该 CLI 并登录，再运行 chorus-cli agents --refresh 重新探测\n\
                                     2) 换一个已安装的 agent（见下）\n\
                                     3) 只想先验证链路，用 shell 会话（不需要任何 agent）\n\
                                     \n\
                                     本机已安装: {available}\n\
                                     shell 会话示例：\n\
                                       chorus-cli create --program sh --arg -c --arg \"echo ok\" --agent shell --workspace /tmp",
                                    agent = agent_id,
                                    program = adapter.program(),
                                ),
                            }));
                        }
                    }
                }
            }
            let program = request
                .get("program")
                .and_then(Value::as_str)
                .unwrap_or("sh");
            let mut args: Vec<String> = request
                .get("args")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let agent = request
                .get("agent")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            // 未显式指定参数时用适配器默认值：某些 CLI 必须带子命令才进交互模式
            // （cursor 不带 `agent` 会直接退出；此前桌面壳不传 args 因此会话秒退）。
            if args.is_empty()
                && let Some(adapter) = chorus_plugins_official::agents::catalog()
                    .into_iter()
                    .find(|adapter| adapter.id() == agent)
            {
                args = adapter.default_args();
            }
            let workspace = request
                .get("workspace")
                .and_then(Value::as_str)
                .unwrap_or(".");
            let want_worktree = request
                .get("worktree")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            // 可选：为会话创建独立 git worktree（同一仓库并行改动互不冲突）
            let mut effective_workspace = workspace.to_string();
            let mut worktree_path: Option<String> = None;
            if want_worktree {
                match create_worktree(workspace, agent) {
                    Ok(path) => {
                        effective_workspace = path.to_string_lossy().into_owned();
                        worktree_path = Some(effective_workspace.clone());
                    }
                    Err(err) => {
                        return Outcome::Reply(json!({
                            "ok": false,
                            "error": format!("创建 worktree 失败: {err}"),
                        }));
                    }
                }
            }
            let workspace = effective_workspace.as_str();
            let mut spec = PtySpawn::new(program, args);
            // cwd 默认必须落在 workspace（worktree 会话就是 worktree 路径）；
            // 此前 cwd 只从请求的 "cwd" 字段取，缺省时继承了 daemon 自身的工作目录。
            spec.cwd = request
                .get("cwd")
                .and_then(Value::as_str)
                .map(PathBuf::from)
                .or_else(|| {
                    let path = PathBuf::from(workspace);
                    path.is_dir().then_some(path)
                });
            // ACP 协议（claude-acp 等）需要 JSON-RPC 握手，不能按 PTY 承载：
            // 走 AcpSession 后端，把通知转成文本推入同一条事件流，前端无需感知差异。
            let is_acp = chorus_plugins_official::agents::catalog()
                .into_iter()
                .any(|adapter| adapter.id() == agent && adapter.protocol() == "acp");
            let created = if is_acp {
                match chorus_core::acp::AcpSession::spawn(program, workspace) {
                    Ok(session) => {
                        // 记录 ACP 会话 id，供后续 resume 用 session/load 恢复对话上下文
                        let acp_id = session.acp_session_id().to_string();
                        manager.create_with_backend_full(
                            Box::new(session),
                            &spec,
                            agent,
                            workspace,
                            "acp",
                            Some(acp_id),
                        )
                    }
                    Err(err) => {
                        return Outcome::Reply(json!({
                            "ok": false,
                            "error": format!("ACP 会话启动失败: {err}"),
                        }));
                    }
                }
            } else {
                manager.create(spec, agent, workspace)
            };
            Outcome::Reply(match created {
                Ok(id) => {
                    if let Some(path) = &worktree_path {
                        manager.record_worktree(&id, path);
                    }
                    json!({"ok": true, "session": id, "worktree": worktree_path})
                }
                Err(err) => error_json(&err),
            })
        }
        "subscribe" => {
            let session = request.get("session").and_then(Value::as_str).unwrap_or("");
            let from = request.get("from").and_then(Value::as_u64).unwrap_or(0);
            match manager.subscribe(session, from) {
                Ok((replay, rx)) => {
                    let replay: Vec<Value> = replay
                        .into_iter()
                        .map(|r| serde_json::to_value(r).unwrap_or(Value::Null))
                        .collect();
                    Outcome::Stream {
                        reply: json!({"ok": true, "replay": replay}),
                        events: rx,
                    }
                }
                Err(err) => Outcome::Reply(error_json(&err)),
            }
        }
        "input" => {
            let session = request.get("session").and_then(Value::as_str).unwrap_or("");
            let data = request.get("data").and_then(Value::as_str).unwrap_or("");
            if std::env::var("CHORUS_INPUT_DEBUG").is_ok() {
                eprintln!("input-debug session={session} bytes={}", data.len());
            }
            Outcome::Reply(match manager.write(session, data.as_bytes()) {
                Ok(()) => json!({"ok": true}),
                Err(err) => {
                    // 会话已退出时底层是 EBADF/EIO，只报「I/O error」用户无从判断。
                    // 明确说是会话结束，并告诉他怎么继续。
                    let text = err.to_string();
                    if text.contains("os error 5") || text.contains("os error 9") {
                        let state = manager
                            .list()
                            .ok()
                            .and_then(|rows| rows.into_iter().find(|row| row.id == session))
                            .map(|row| match row.exit_code {
                                Some(code) => format!("已退出（exit={code}）"),
                                None if row.interrupted => "已中断".to_string(),
                                None => "仍在运行".to_string(),
                            })
                            .unwrap_or_else(|| "已不存在".to_string());
                        json!({
                            "ok": false,
                            "error": format!(
                                "该会话{state}，无法再输入。用 `resume {session}` 从当前上下文继续，或用 `create` 新建会话。"
                            ),
                        })
                    } else {
                        error_json(&err)
                    }
                }
            })
        }
        "approval-policy" => {
            let action = request
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("list");
            let workspace = request
                .get("workspace")
                .and_then(Value::as_str)
                .unwrap_or("");
            Outcome::Reply(match action {
                "allow" => match manager.allow_approvals_for(workspace) {
                    Ok(()) => {
                        record_security_audit(
                            manager.log().dir(),
                            "approval-policy",
                            "allow",
                            workspace,
                        );
                        json!({"ok": true, "policy": manager.approval_policy().unwrap_or_default()})
                    }
                    Err(err) => error_json(&err),
                },
                "deny" => match manager.deny_approvals_for(workspace) {
                    Ok(_) => {
                        record_security_audit(
                            manager.log().dir(),
                            "approval-policy",
                            "deny",
                            workspace,
                        );
                        json!({"ok": true, "policy": manager.approval_policy().unwrap_or_default()})
                    }
                    Err(err) => error_json(&err),
                },
                _ => match manager.approval_policy() {
                    Ok(policy) => json!({"ok": true, "policy": policy}),
                    Err(err) => error_json(&err),
                },
            })
        }
        "doctor" => Outcome::Reply(doctor_report(manager, plugins, secrets)),
        "config" => Outcome::Reply(json!({"ok": true, "config": config_report()})),
        "diagnostics" => {
            // 诊断包：聚合 doctor/info/storage/sessions/audit，便于排障时一次性收集
            let mut authed_flag = true;
            let audit = match execute(
                &json!({"cmd":"audit","limit":50,"unified":true}),
                manager,
                auth,
                plugins,
                secrets,
                &mut authed_flag,
                false,
            ) {
                Outcome::Reply(reply) => reply,
                Outcome::Stream { reply, .. } => reply,
            };
            let storage = match execute(
                &json!({"cmd":"storage"}),
                manager,
                auth,
                plugins,
                secrets,
                &mut authed_flag,
                false,
            ) {
                Outcome::Reply(reply) => reply,
                Outcome::Stream { reply, .. } => reply,
            };
            // 与 list 命令同口径：包含 daemon 重启后发现的中断会话
            let mut session_summaries: Vec<Value> = manager
                .list()
                .unwrap_or_default()
                .into_iter()
                .map(|s| {
                    json!({
                        "id": s.id,
                        "agent": s.agent,
                        "workspace": s.workspace,
                        "pid": s.pid,
                        "exit_code": s.exit_code,
                        "interrupted": s.interrupted,
                    })
                })
                .collect();
            if let Ok(interrupted) = manager.interrupted() {
                session_summaries.extend(interrupted.into_iter().map(|s| {
                    json!({
                        "id": s.id,
                        "agent": s.agent,
                        "workspace": s.workspace,
                        "pid": s.pid,
                        "exit_code": s.exit_code,
                        "interrupted": s.interrupted,
                    })
                }));
            }
            // 每个会话最近 20 条事件的序号与类型（不含负载）：用于快速判断卡在哪一步
            let mut tails: Vec<Value> = Vec::new();
            for id in manager.log().session_ids().into_iter().take(20) {
                let Ok(records) = manager.log().replay(&id, 0) else {
                    continue;
                };
                let last_seq = records.last().map(|r| r.seq).unwrap_or(0);
                let start = records.len().saturating_sub(20);
                let events: Vec<Value> = records[start..]
                    .iter()
                    .map(|record| {
                        let mut event = record.event.clone();
                        event.strip_payload();
                        let kind = serde_json::to_value(&event)
                            .ok()
                            .and_then(|value| {
                                value.as_object().and_then(|obj| obj.keys().next().cloned())
                            })
                            .unwrap_or_else(|| "?".into());
                        json!({"seq": record.seq, "kind": kind})
                    })
                    .collect();
                tails.push(json!({
                    "session": id,
                    "last_seq": last_seq,
                    "events": events,
                }));
            }
            let event_tails = tails;
            Outcome::Reply(json!({
                "ok": true,
                "generated_ms": server_now_ms(),
                "uptime_ms": server_uptime_ms(),
                "started_ms": server_now_ms().saturating_sub(server_uptime_ms()),
                "version": env!("CARGO_PKG_VERSION"),
                "proto": chorus_proto::PROTO_MAJOR,
                "endpoints": server_info()
                    .lock()
                    .map(|info| info.clone())
                    .unwrap_or_else(|_| json!({})),
                "doctor": doctor_report(manager, plugins, secrets),
                "storage": storage,
                "session_summaries": session_summaries,
                "audit": audit,
                "config": config_report(),
                "event_tails": event_tails,
            }))
        }
        "storage" => {
            let dir_size = |path: &std::path::Path| -> u64 {
                let mut total = 0u64;
                let mut stack = vec![path.to_path_buf()];
                while let Some(current) = stack.pop() {
                    let Ok(entries) = std::fs::read_dir(&current) else {
                        continue;
                    };
                    for entry in entries.flatten() {
                        let meta = match entry.metadata() {
                            Ok(meta) => meta,
                            Err(_) => continue,
                        };
                        if meta.is_dir() {
                            stack.push(entry.path());
                        } else {
                            total += meta.len();
                        }
                    }
                }
                total
            };
            let root = manager.log().dir().parent().unwrap_or(manager.log().dir());
            Outcome::Reply(match manager.storage_stats() {
                Ok(stats) => json!({
                    "ok": true,
                    "sessions": stats.sessions,
                    "session_bytes": stats.total_bytes,
                    "live": stats.live,
                    "interrupted": stats.interrupted,
                    "exited": stats.exited,
                    "data_bytes": dir_size(root),
                    "storage_max_bytes": std::env::var("CHORUS_STORAGE_MAX_BYTES")
                        .ok()
                        .and_then(|value| value.parse::<u64>().ok())
                        .unwrap_or(0),
                    "storage_keep": std::env::var("CHORUS_STORAGE_KEEP")
                        .ok()
                        .and_then(|value| value.parse::<usize>().ok())
                        .unwrap_or(20),
                    // 磁盘可用空间：实测磁盘写满会让 daemon 静默失败（本项目踩过 3 次），
                    // 所以在存储面板里直接给出剩余量，便于提前发现。
                    "disk_free_bytes": disk_free_bytes(root),
                }),
                Err(err) => error_json(&err),
            })
        }
        "prune" => {
            // 默认保留数应尊重 CHORUS_STORAGE_KEEP：实测设了该变量 prune 仍用 100，
            // 变量完全没生效（用户以为配置了保留策略，其实没有）。
            let default_keep = std::env::var("CHORUS_STORAGE_KEEP")
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or(20);
            let keep = request
                .get("keep")
                .and_then(Value::as_u64)
                .unwrap_or(default_keep) as usize;
            Outcome::Reply(match manager.prune_exited_sessions(keep) {
                Ok(removed) => json!({"ok": true, "removed": removed, "keep": keep}),
                Err(err) => error_json(&err),
            })
        }
        "policy-history" => Outcome::Reply(json!({
            "ok": true,
            "history": manager.approval_policy_history(),
        })),
        "events" => {
            let session = request.get("session").and_then(Value::as_str).unwrap_or("");
            let from = request.get("from").and_then(Value::as_u64).unwrap_or(0);
            // meta=true 时去掉 PTY 负载：大日志的完整回放 JSON 可能超过行长度上限，
            // 逐条展示/校验用法只需要序号与事件类型。
            let meta = request
                .get("meta")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            Outcome::Reply(match manager.log().replay(session, from) {
                Ok(mut records) => {
                    if meta {
                        for record in &mut records {
                            record.event.strip_payload();
                        }
                    }
                    json!({"ok": true, "records": records})
                }
                Err(err) => json!({"ok": false, "error": err.to_string()}),
            })
        }
        "tool-call" => {
            let session = request.get("session").and_then(Value::as_str).unwrap_or("");
            let tool = request
                .get("tool")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let args = request.get("args").and_then(Value::as_str).unwrap_or("");
            Outcome::Reply(
                match manager.emit_tool_call(session, tool, args.as_bytes()) {
                    Ok(record) => json!({"ok": true, "seq": record.seq}),
                    Err(err) => error_json(&err),
                },
            )
        }
        "approval-request" => {
            let session = request.get("session").and_then(Value::as_str).unwrap_or("");
            let reason = request.get("reason").and_then(Value::as_str).unwrap_or("");
            Outcome::Reply(match manager.emit_approval_request(session, reason) {
                Ok(record) => json!({"ok": true, "seq": record.seq}),
                Err(err) => error_json(&err),
            })
        }
        "approval-resolve" => {
            let session = request.get("session").and_then(Value::as_str).unwrap_or("");
            let approved = request
                .get("approved")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            Outcome::Reply(match manager.emit_approval_resolved(session, approved) {
                Ok(record) => json!({"ok": true, "seq": record.seq, "approved": approved}),
                Err(err) => error_json(&err),
            })
        }
        "resize" => {
            let session = request.get("session").and_then(Value::as_str).unwrap_or("");
            // 之前直接 `as u16`：传 65536 会静默截断成 0，
            // 传 0 也照收 —— 会话会停在 0×0 的终端上，后续渲染全乱。
            // 实测：`resize <id> 0 0` 返回 ok，snapshot 里 cols 变成 0。
            let rows_raw = request.get("rows").and_then(Value::as_u64).unwrap_or(24);
            let cols_raw = request.get("cols").and_then(Value::as_u64).unwrap_or(80);
            if !(1..=u16::MAX as u64).contains(&rows_raw)
                || !(1..=u16::MAX as u64).contains(&cols_raw)
            {
                return Outcome::Reply(json!({
                    "ok": false,
                    "error": format!(
                        "resize 尺寸必须在 1..={} 之间（收到 rows={rows_raw} cols={cols_raw}）",
                        u16::MAX
                    ),
                }));
            }
            let rows = rows_raw as u16;
            let cols = cols_raw as u16;
            Outcome::Reply(match manager.resize(session, rows, cols) {
                Ok(()) => json!({"ok": true}),
                Err(err) => error_json(&err),
            })
        }
        "kill" => {
            let session = request.get("session").and_then(Value::as_str).unwrap_or("");
            Outcome::Reply(match manager.terminate(session) {
                Ok(()) => json!({"ok": true}),
                Err(err) => error_json(&err),
            })
        }
        "devices" => Outcome::Reply(json!({"ok": true, "devices": auth.devices()})),
        "device-revoke" => {
            let id = request.get("id").and_then(Value::as_str).unwrap_or("");
            Outcome::Reply(match auth.revoke(id) {
                Ok(remaining) => json!({"ok": true, "remaining": remaining}),
                Err(err) => json!({"ok": false, "error": err.to_string()}),
            })
        }
        "device-pubkey" => {
            Outcome::Reply(json!({"ok": true, "pubkey": secrets.device_public_key()}))
        }
        "pairing-code" => {
            let peer = request.get("peer").and_then(Value::as_str).unwrap_or("");
            Outcome::Reply(match secrets.pairing_code(peer) {
                Ok(code) => json!({"ok": true, "code": code}),
                Err(err) => json!({"ok": false, "error": err.to_string()}),
            })
        }
        "vault-status" => {
            let (version, count) = secrets.status().unwrap_or((0, 0));
            Outcome::Reply(json!({
                "ok": true,
                "version": version,
                "count": count,
                "pubkey": secrets.device_public_key(),
                "peers": secrets.peers(),
                "conflicts": secrets.conflicts(),
                "key_epoch": secrets.key_epoch(),
            }))
        }
        "peers" => {
            let detailed: Vec<Value> = secrets
                .peers_with_addr()
                .into_iter()
                .map(|(peer, addr)| {
                    let epoch = secrets.peer_epoch(&peer).unwrap_or(0);
                    json!({"pubkey": peer, "addr": addr, "key_epoch": epoch})
                })
                .collect();
            Outcome::Reply(json!({"ok": true, "peers": secrets.peers(), "detailed": detailed}))
        }
        "sync-bundle" => {
            let peer = request.get("peer").and_then(Value::as_str).unwrap_or("");
            Outcome::Reply(match secrets.export_sync_bundle(peer) {
                Ok(sealed) => json!({"ok": true, "sealed": sealed}),
                Err(err) => json!({"ok": false, "error": err.to_string()}),
            })
        }
        "vault-rotate" => Outcome::Reply(match secrets.rotate() {
            Ok(version) => json!({"ok": true, "version": version}),
            Err(err) => json!({"ok": false, "error": err.to_string()}),
        }),
        "pair-initiate" => {
            let peer = request.get("peer").and_then(Value::as_str).unwrap_or("");
            let addr = request.get("addr").and_then(Value::as_str);
            Outcome::Reply(match secrets.pair_initiate(peer, addr) {
                Ok(pending) => {
                    json!({"ok": true, "id": pending.id, "code": pending.code, "peer": pending.peer})
                }
                Err(err) => json!({"ok": false, "error": err.to_string()}),
            })
        }
        "pair-confirm" => {
            let id = request.get("id").and_then(Value::as_str).unwrap_or("");
            Outcome::Reply(match secrets.pair_confirm(id) {
                Ok(sealed) => json!({"ok": true, "sealed": sealed}),
                Err(err) => json!({"ok": false, "error": err.to_string()}),
            })
        }
        "pair-complete" => {
            let id = request.get("id").and_then(Value::as_str).unwrap_or("");
            let sealed = request.get("sealed").and_then(Value::as_str).unwrap_or("");
            Outcome::Reply(match secrets.pair_complete(id, sealed) {
                Ok(imported) => json!({"ok": true, "imported": imported}),
                Err(err) => json!({"ok": false, "error": err.to_string()}),
            })
        }
        "pair-status" => {
            let id = request.get("id").and_then(Value::as_str).unwrap_or("");
            Outcome::Reply(match secrets.pair_status(id) {
                Ok(Some(pending)) => json!({"ok": true, "status": {
                    "id": pending.id, "peer": pending.peer, "code": pending.code,
                    "confirmed": pending.confirmed,
                }}),
                Ok(None) => json!({"ok": false, "error": "pairing not found"}),
                Err(err) => json!({"ok": false, "error": err.to_string()}),
            })
        }
        "vault-set" => {
            let name = request.get("name").and_then(Value::as_str).unwrap_or("");
            let value = request.get("value").and_then(Value::as_str).unwrap_or("");
            Outcome::Reply(match secrets.set(name, value) {
                Ok(()) => json!({"ok": true}),
                Err(err) => json!({"ok": false, "error": err.to_string()}),
            })
        }
        "vault-get" => {
            let name = request.get("name").and_then(Value::as_str).unwrap_or("");
            Outcome::Reply(match secrets.get(name) {
                Ok(Some(value)) => json!({"ok": true, "value": value}),
                Ok(None) => json!({"ok": true, "value": null}),
                Err(err) => json!({"ok": false, "error": err.to_string()}),
            })
        }
        "vault-list" => Outcome::Reply(match secrets.list() {
            Ok(names) => json!({"ok": true, "names": names}),
            Err(err) => json!({"ok": false, "error": err.to_string()}),
        }),
        "vault-export" => {
            let to = request.get("to").and_then(Value::as_str).unwrap_or("");
            Outcome::Reply(match secrets.export_to(to) {
                Ok(sealed) => json!({"ok": true, "sealed": sealed}),
                Err(err) => json!({"ok": false, "error": err.to_string()}),
            })
        }
        "vault-import" => {
            let sealed = request.get("sealed").and_then(Value::as_str).unwrap_or("");
            Outcome::Reply(match secrets.import_sealed(sealed) {
                Ok(count) => json!({"ok": true, "imported": count}),
                Err(err) => json!({"ok": false, "error": err.to_string()}),
            })
        }
        "search" => {
            // 跨会话搜索：在指定（或全部）会话的最近输出里找关键词，
            // 返回命中行 + 会话元信息，供 GUI/TUI/Web 的「全局搜索」使用。
            let query = request.get("query").and_then(Value::as_str).unwrap_or("");
            let only = request.get("session").and_then(Value::as_str).unwrap_or("");
            let tail_bytes = request
                .get("tail_bytes")
                .and_then(Value::as_u64)
                .unwrap_or(256 * 1024) as usize;
            let max_hits = request
                .get("max_hits")
                .and_then(Value::as_u64)
                .unwrap_or(200) as usize;
            if query.is_empty() {
                return Outcome::Reply(json!({"ok": false, "error": "query 不能为空"}));
            }
            let needle = query.to_lowercase();
            // 搜索必须覆盖**已退出**的会话：用户搜历史输出是最主要的用途之一。
            // 只查 manager.list()（内存中活跃的）会让搜索在会话跑完后什么都找不到。
            // 搜索必须覆盖**已退出**的会话：用户搜历史输出是最主要的用途之一。
            // 只查 manager.list()（内存中活跃的）会让搜索在会话跑完后什么都找不到。
            // 与 `list --all` 一致：扫描磁盘上的 .meta.json 得到历史会话 id。
            let mut session_ids: Vec<(String, String)> = manager
                .list()
                .unwrap_or_default()
                .into_iter()
                .map(|r| (r.id.clone(), r.agent.clone()))
                .collect();
            if only.is_empty() {
                let live: std::collections::HashSet<String> =
                    session_ids.iter().map(|(id, _)| id.clone()).collect();
                let dir = manager.log().dir().to_path_buf();
                if let Ok(entries) = std::fs::read_dir(&dir) {
                    for entry in entries.flatten() {
                        let name = entry.file_name().to_string_lossy().to_string();
                        let Some(id) = name.strip_suffix(".meta.json") else {
                            continue;
                        };
                        if live.contains(id) {
                            continue;
                        }
                        let agent = std::fs::read_to_string(entry.path())
                            .ok()
                            .and_then(|raw| {
                                serde_json::from_str::<serde_json::Value>(&raw)
                                    .ok()
                                    .and_then(|m| {
                                        m.get("agent")
                                            .and_then(|v| v.as_str())
                                            .map(|s| s.to_string())
                                    })
                            })
                            .unwrap_or_else(|| "?".to_string());
                        session_ids.push((id.to_string(), agent));
                    }
                }
            }
            let sessions = match Ok::<_, CoreError>(session_ids) {
                Ok(rows) => rows,
                Err(err) => return Outcome::Reply(error_json(&err)),
            };
            let mut hits: Vec<Value> = Vec::new();
            let mut scanned = 0usize;
            for (row_id, row_agent) in sessions {
                if !only.is_empty() && row_id != only {
                    continue;
                }
                let Ok(snapshot) = manager.snapshot(&row_id, tail_bytes) else {
                    continue;
                };
                scanned += 1;
                // 搜索必须扫**原始文本**而不是 40 行屏幕还原：
                // 实测 2000 行输出里 39 处命中（全是屏幕上残留的），
                // 而 tail 里其实有 2000 处 —— 长会话的搜索形同虚设。
                // 屏幕还原只用于「显示」，用于「检索」会系统性丢结果。
                let _ = chorus_term::Emulator::new(40, 200);
                let raw_text = snapshot.tail.replace("\r\n", "\n");
                for (line_no, line) in raw_text.lines().enumerate() {
                    if !line.to_lowercase().contains(&needle) {
                        continue;
                    }
                    hits.push(json!({
                        "session": row_id,
                        "agent": row_agent,
                        "workspace": "",
                        "line_no": line_no + 1,
                        "text": line.chars().take(240).collect::<String>(),
                        "truncated_log": snapshot.truncated,
                    }));
                    if hits.len() >= max_hits {
                        break;
                    }
                }
                if hits.len() >= max_hits {
                    break;
                }
            }
            Outcome::Reply(json!({
                "ok": true,
                "query": query,
                "scanned_sessions": scanned,
                "hits": hits,
                "truncated": hits.len() >= max_hits,
            }))
        }
        "worktree-status" => {
            // 预览某会话的 worktree 改动（合并前必须能看清会带进来什么）
            let session = request.get("session").and_then(Value::as_str).unwrap_or("");
            let Some(path) = worktree_path_of(manager, session) else {
                return Outcome::Reply(json!({
                    "ok": false,
                    "error": "该会话没有独立 worktree；若改动已被合并过，请用 worktree-status 确认",
                }));
            };
            match worktree_changes(std::path::Path::new(&path)) {
                Ok(changes) => Outcome::Reply(json!({
                    "ok": true,
                    "worktree": path,
                    "files": changes.files,
                    "shortstat": changes.shortstat,
                    "entries": changes.entries.iter().take(50).collect::<Vec<_>>(),
                })),
                Err(err) => Outcome::Reply(json!({"ok": false, "error": err.to_string()})),
            }
        }
        "worktree-merge" => {
            // 把 worktree 改动合并回主仓库（冲突时完全回滚）。
            // `verify` 可选：合并后在该仓库执行校验命令；失败则**自动回滚**。
            // 这是 git 层面无法覆盖的那类冲突（语义冲突）的最后一道防线。
            let session = request.get("session").and_then(Value::as_str).unwrap_or("");
            let Some(path) = worktree_path_of(manager, session) else {
                return Outcome::Reply(json!({
                    "ok": false,
                    "error": "该会话没有独立 worktree；若改动已被合并过，请用 worktree-status 确认",
                }));
            };
            let workspace = request.get("workspace").and_then(Value::as_str);
            let repo = std::path::Path::new(workspace.unwrap_or("."));
            // `take_theirs`：冲突时直接用 worktree 版本覆盖主仓库对应文件。
            // 冲突后用户往往只想「以这个 agent 的版本为准」，让它去手动 rebase 不现实。
            let take_theirs = request
                .get("take_theirs")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let verify = request
                .get("verify")
                .and_then(Value::as_str)
                .filter(|cmd| !cmd.trim().is_empty());
            match merge_worktree(repo, std::path::Path::new(&path), take_theirs) {
                Ok(message) => {
                    let Some(command) = verify else {
                        return Outcome::Reply(json!({
                            "ok": true,
                            "worktree": path,
                            "message": message,
                            "verified": Value::Null,
                        }));
                    };
                    // 合并后校验：失败要把主仓库恢复到合并前（用 stash 记录）
                    match run_verify(repo, command) {
                        Ok(outcome) if outcome.success => Outcome::Reply(json!({
                            "ok": true,
                            "worktree": path,
                            "message": format!("{message}；校验通过"),
                            "verified": {
                                "command": command,
                                "success": true,
                                "summary": outcome.summary,
                            },
                        })),
                        Ok(outcome) => {
                            let rolled = rollback_merge(repo, &path);
                            Outcome::Reply(json!({
                                "ok": false,
                                "error": format!(
                                    "合并后校验失败，已回滚主仓库：{}",
                                    outcome.summary
                                ),
                                "verified": {
                                    "command": command,
                                    "success": false,
                                    "summary": outcome.summary,
                                },
                                "rolled_back": rolled,
                            }))
                        }
                        Err(err) => Outcome::Reply(json!({"ok": false, "error": err.to_string()})),
                    }
                }
                Err(err) => Outcome::Reply(json!({"ok": false, "error": err.to_string()})),
            }
        }
        "snapshot" => {
            let session = request.get("session").and_then(Value::as_str).unwrap_or("");
            let tail_bytes = request
                .get("tail_bytes")
                .and_then(Value::as_u64)
                .unwrap_or(4096) as usize;
            match manager.snapshot(session, tail_bytes) {
                Ok(snap) => Outcome::Reply(json!({"ok": true, "snapshot": {
                    "id": snap.id, "agent": snap.agent, "workspace": snap.workspace,
                    "pid": snap.pid, "exit_code": snap.exit_code,
                    "last_seq": snap.last_seq, "truncated": snap.truncated, "tail": snap.tail,
                    "rows": snap.rows, "cols": snap.cols,
                }})),
                Err(err) => Outcome::Reply(error_json(&err)),
            }
        }
        "results" => {
            let session = request.get("session").and_then(Value::as_str).unwrap_or("");
            let tail_bytes = request
                .get("tail_bytes")
                .and_then(Value::as_u64)
                .unwrap_or(64 * 1024) as usize;
            match manager.snapshot(session, tail_bytes) {
                Ok(snap) => {
                    // 成果提取不能走「终端屏幕还原」：仿真器只有固定行数（40 行），
                    // 长会话里早期的成果会随滚动永久消失。
                    // 实测：200 条 `test result: ok` 的会话，只提取到 10 条成果，
                    // 而原始日志里 200 条都在。
                    // 改用终端仿真 **加** 原始文本双路解析并合并：
                    // 屏幕文本负责还原被光标控制序列打散的排版，原始文本负责补回滚出屏幕的部分。
                    // 统一走 report::results_from_tail（导出 / 搜索 / 徽章三处必须同一口径）。
                    // 曾各自实现，同一个「只扫 40 行终端屏幕」的缺陷分别发作了三次。
                    let results: Vec<Value> =
                        chorus_core::report::results_from_tail(snap.tail.as_str())
                            .into_iter()
                            .map(|(_, title, ok)| json!({"title": title, "ok": ok}))
                            .collect();
                    // 命令卡计数仍需要完整 blocks（这是排版信息，不是成果检索）
                    let mut emulator = chorus_term::Emulator::new(40, 160);
                    let _ = emulator.feed(snap.tail.as_bytes());
                    let blocks = chorus_core::report::parse_blocks(&emulator.screen_text());
                    let command_count = blocks
                        .iter()
                        .filter(|block| matches!(block, chorus_core::report::Block::Command { .. }))
                        .count();
                    let state =
                        chorus_core::report::session_state_label(snap.exit_code, snap.interrupted);
                    let meta = chorus_core::report::SessionMeta {
                        id: &snap.id,
                        agent: &snap.agent,
                        workspace: &snap.workspace,
                        state: &state,
                    };
                    let generated_at =
                        chorus_core::report::format_timestamp(server_now_ms() / 1000);
                    let markdown =
                        chorus_core::report::results_markdown(&meta, &blocks, &generated_at);
                    // 只有显式请求时才生成 HTML（页面按钮导出用），避免轮询时白算
                    let want_html = request
                        .get("html")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let mut reply = json!({
                        "ok": true,
                        "session": snap.id,
                        "results": results,
                        "command_count": command_count,
                        "markdown": markdown,
                        // 结果基于 tail 解析：日志被压缩或输出超过窗口时，早期成果可能缺失
                        "tail_bytes": tail_bytes,
                        "log_truncated": snap.truncated,
                        "last_seq": snap.last_seq,
                    });
                    if want_html {
                        reply["html"] = json!(chorus_core::report::results_html(
                            &meta,
                            &blocks,
                            &generated_at
                        ));
                    }
                    Outcome::Reply(reply)
                }
                Err(err) => Outcome::Reply(error_json(&err)),
            }
        }
        "agents" => {
            // 适配器探测带 60s 缓存（refresh=true 时强制重探测），避免频繁 spawn 子进程
            let want_refresh = request
                .get("refresh")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            static AGENTS_CACHE: std::sync::Mutex<Option<(std::time::Instant, Value)>> =
                std::sync::Mutex::new(None);
            let cached = if want_refresh {
                None
            } else {
                AGENTS_CACHE.lock().ok().and_then(|slot| {
                    slot.as_ref().and_then(|(at, value)| {
                        (at.elapsed() < std::time::Duration::from_secs(60)).then(|| value.clone())
                    })
                })
            };
            let value = match cached {
                Some(value) => value,
                None => {
                    use chorus_plugins_official::agents::catalog;
                    let mut list = Vec::new();
                    for adapter in catalog() {
                        let detection = adapter.detect();
                        list.push(json!({
                            "id": adapter.id(),
                            "program": adapter.program(),
                            "installed": detection.installed,
                            "version": detection.version,
                            "description": adapter.description(),
                            "protocol": adapter.protocol(),
                        }));
                    }
                    let value = json!({"ok": true, "agents": list});
                    if let Ok(mut slot) = AGENTS_CACHE.lock() {
                        *slot = Some((std::time::Instant::now(), value.clone()));
                    }
                    value
                }
            };
            Outcome::Reply(value)
        }
        "share-create" => {
            let session = request.get("session").and_then(Value::as_str).unwrap_or("");
            let ttl = request
                .get("ttl_seconds")
                .and_then(Value::as_u64)
                .unwrap_or(24 * 3600);
            Outcome::Reply(match session_report_html(manager, session, 64 * 1024) {
                Ok(html) => {
                    let token = crate::web::shares().create(session, html, ttl);
                    let base = server_info().lock().ok().and_then(|info| {
                        info.get("http").and_then(Value::as_str).map(str::to_string)
                    });
                    // 没开 --http 时只能给相对路径，用户复制后打不开。
                    // 补一句说明，否则「分享链接: /share/xxx」看起来就像坏链接。
                    let url = match base {
                        Some(base) => format!("{base}share/{token}"),
                        None => {
                            format!("/share/{token}（daemon 未开 --http，此路径需拼到监听地址后）")
                        }
                    };
                    json!({
                        "ok": true,
                        "token": token,
                        "url": url,
                        "ttl_seconds": ttl,
                    })
                }
                Err(err) => error_json(&err),
            })
        }
        "share-list" => {
            let rows = crate::web::shares().list();
            Outcome::Reply(json!({
                "ok": true,
                "count": rows.len(),
                "shares": rows
                    .iter()
                    .map(|row| json!({
                        "token_prefix": row.token_prefix,
                        "session": row.session,
                        "age_seconds": row.age_seconds,
                        "remaining_seconds": row.remaining_seconds,
                    }))
                    .collect::<Vec<_>>(),
            }))
        }
        "share-revoke" => {
            let token = request.get("token").and_then(Value::as_str).unwrap_or("");
            let revoked = crate::web::shares().revoke(token);
            Outcome::Reply(json!({"ok": true, "revoked": revoked}))
        }
        "info" => Outcome::Reply(json!({
            "ok": true,
            "version": env!("CARGO_PKG_VERSION"),
            "proto": chorus_proto::PROTO_MAJOR,
            "session_count": manager.list().map(|s| s.len()).unwrap_or(0),
            "plugins": plugins.ready_count(),
            "devices": auth.device_count(),
            "uptime_ms": server_uptime_ms(),
            "started_ms": server_now_ms().saturating_sub(server_uptime_ms()),
            "endpoints": server_info()
                .lock()
                .map(|info| info.clone())
                .unwrap_or_else(|_| json!({})),
        })),
        "plugins" => Outcome::Reply(json!({"ok": true, "plugins": plugins.list()})),
        "audit" => {
            let req_id = request.get("audit_req_id").cloned().unwrap_or(Value::Null);
            let limit = request.get("limit").and_then(Value::as_u64).unwrap_or(50) as usize;
            let source_filter = request
                .get("source")
                .and_then(Value::as_str)
                .map(str::to_string);
            let since_ms = request.get("since_ms").and_then(Value::as_u64);
            let until_ms = request.get("until_ms").and_then(Value::as_u64);
            let entries = plugins.audit(limit);
            let mut unified: Vec<Value> = Vec::new();
            for record in &entries {
                // audit.log 里既有插件加载记录（id/status），也有敏感操作记录
                // （source/action）——后者此前被统一改写成 "plugin"，导致永远看不出来源。
                let (source, action, detail) = match (
                    record.get("source").and_then(Value::as_str),
                    record.get("action").and_then(Value::as_str),
                ) {
                    (Some(source), Some(action)) => (
                        source.to_string(),
                        action.to_string(),
                        record
                            .get("detail")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                    ),
                    _ => (
                        "plugin".to_string(),
                        record
                            .get("status")
                            .and_then(Value::as_str)
                            .or_else(|| record.get("kind").and_then(Value::as_str))
                            .unwrap_or("plugin")
                            .to_string(),
                        record
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or("?")
                            .to_string(),
                    ),
                };
                unified.push(json!({
                    "ts_ms": record.get("ts_ms").and_then(Value::as_u64).unwrap_or(0),
                    "source": source,
                    "action": action,
                    "detail": detail,
                }));
            }
            for line in manager.approval_policy_history() {
                if let Ok(value) = serde_json::from_str::<Value>(&line) {
                    unified.push(json!({
                        "ts_ms": value.get("ts_ms").and_then(Value::as_u64).unwrap_or(0),
                        "source": "policy",
                        "action": value.get("action").and_then(Value::as_str).unwrap_or("change"),
                        "detail": value.get("workspace").and_then(Value::as_str).unwrap_or(""),
                    }));
                }
            }
            for record in secrets.vault_audit_history() {
                unified.push(json!({
                    "ts_ms": record.get("ts_ms").and_then(Value::as_u64).unwrap_or(0),
                    "source": "vault",
                    "action": record.get("action").and_then(Value::as_str).unwrap_or("op"),
                    "detail": record.get("detail").and_then(Value::as_str).unwrap_or(""),
                }));
            }
            for record in secrets.rotation_history() {
                unified.push(json!({
                    "ts_ms": record.get("ts_ms").and_then(Value::as_u64).unwrap_or(0),
                    "source": "vault",
                    "action": "rotate",
                    "detail": format!("version={}", record.get("version").and_then(Value::as_u64).unwrap_or(0)),
                }));
            }
            unified.sort_by(|a, b| {
                b.get("ts_ms")
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
                    .cmp(&a.get("ts_ms").and_then(Value::as_u64).unwrap_or(0))
            });
            if let Some(source) = &source_filter {
                unified.retain(|entry| {
                    entry.get("source").and_then(Value::as_str) == Some(source.as_str())
                });
            }
            if let Some(since) = since_ms {
                unified.retain(|entry| {
                    entry.get("ts_ms").and_then(Value::as_u64).unwrap_or(0) >= since
                });
            }
            if let Some(until) = until_ms {
                unified.retain(|entry| {
                    entry.get("ts_ms").and_then(Value::as_u64).unwrap_or(0) <= until
                });
            }
            unified.truncate(limit);
            Outcome::Reply(json!({
                "ok": true,
                "entries": entries,
                "unified": unified,
                // 回显请求筛选与请求号，客户端用它丢弃在途旧请求的响应
                "audit_source": source_filter.clone().unwrap_or_default(),
                "audit_req_id": req_id,
            }))
        }
        "plugin-run" => {
            let id = request.get("id").and_then(Value::as_str).unwrap_or("");
            Outcome::Reply(match plugins.run(id) {
                Ok(code) => json!({"ok": true, "result": code}),
                Err(err) => json!({"ok": false, "error": err}),
            })
        }
        "list" => {
            // `all: true` 时额外列出磁盘上的历史会话（daemon 重启后，
            // 已正常退出的会话不在内存里，普通 list 看不到它们，
            // 但日志和成果都还在 —— 用户会以为「会话丢了」）。
            let include_all = request.get("all").and_then(Value::as_bool).unwrap_or(false);
            let historical: Vec<serde_json::Value> = if include_all {
                let dir = manager.log().dir().to_path_buf();
                let mut rows = Vec::new();
                if let Ok(entries) = std::fs::read_dir(&dir) {
                    for entry in entries.flatten() {
                        let name = entry.file_name().to_string_lossy().to_string();
                        let Some(id) = name.strip_suffix(".meta.json") else {
                            continue;
                        };
                        let Ok(raw) = std::fs::read_to_string(entry.path()) else {
                            continue;
                        };
                        let Ok(meta) = serde_json::from_str::<serde_json::Value>(&raw) else {
                            continue;
                        };
                        rows.push(serde_json::json!({
                            "id": id,
                            "agent": meta.get("agent").and_then(|v| v.as_str()).unwrap_or("?"),
                            "workspace": meta.get("workspace").and_then(|v| v.as_str()).unwrap_or(""),
                            "exit_code": meta.get("exit_code"),
                            "interrupted": false,
                            "historical": true,
                        }));
                    }
                }
                rows.sort_by(|a, b| {
                    b["id"]
                        .as_str()
                        .unwrap_or("")
                        .cmp(a["id"].as_str().unwrap_or(""))
                });
                rows
            } else {
                Vec::new()
            };
            Outcome::Reply(match manager.list() {
                Ok(sessions) => {
                    let health = request
                        .get("health")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let mut describe = |s: chorus_core::SessionInfo| {
                        let mut row = json!({"id": s.id, "agent": s.agent, "workspace": s.workspace,
                               "pid": s.pid, "exit_code": s.exit_code,
                               "interrupted": s.interrupted, "created_ms": s.created_ms});
                        if health {
                            let pending = manager.approval_pending(&s.id).unwrap_or(false);
                            // 成果计数需解析 tail（较贵）。按 (id, last_seq) 缓存：
                            // 桌面每 200ms 轮询一次 list health，40 会话时全量重解析会吃掉单核近两成。
                            // 缓存值：(last_seq, count, 上次解析时刻)。
                            // 加时刻是因为**序号每变一次就重解析**在洪泛输出下会退化成
                            // 每次都全量解析：实测 3 个高速会话时 list health 最大 89ms
                            // （平时 11ms）。高负载时把重解析频率限制在 500ms 一次。
                            static RESULTS_CACHE: std::sync::OnceLock<
                                std::sync::Mutex<std::collections::HashMap<String, ResultsEntry>>,
                            > = std::sync::OnceLock::new();
                            let results_cache = RESULTS_CACHE.get_or_init(|| {
                                std::sync::Mutex::new(std::collections::HashMap::new())
                            });
                            // 先用内存中的事件序号判断缓存是否新鲜；只有序号变化才读 8KB tail 解析
                            let seq_now = manager.current_seq(&s.id).unwrap_or(0);
                            // 2s：成果计数只用于徽章展示，2 秒的陈旧完全可以接受；
                            // 而洪泛输出下每次重解析都要读 8KB + 跑终端仿真，
                            // 40 会话 × 每秒 2 次 = 80 次/秒，会明显拖慢 list health。
                            const RESULTS_REPARSE_MIN: std::time::Duration =
                                std::time::Duration::from_secs(2);
                            let cached = results_cache
                                .lock()
                                .ok()
                                .and_then(|cache| cache.get(&s.id).copied())
                                .filter(|(seq, _, at)| {
                                    // 序号没变 → 直接用；
                                    // 序号变了 → 距上次解析不足 500ms 才沿用旧值，
                                    // 否则重新解析（保证最终一致）
                                    *seq == seq_now || at.elapsed() < RESULTS_REPARSE_MIN
                                });
                            let results_count = match cached {
                                Some((_, count, _)) => count,
                                None => match manager.snapshot(&s.id, 64 * 1024) {
                                    Ok(snapshot) => {
                                        // 统一走 results_from_tail：徽章数字必须等于导出条数。
                                        // 原来看 8KB + 40 行屏幕还原，长会话数字必然偏小（实测 200 条只算 40）。
                                        let count = chorus_core::report::results_from_tail(
                                            snapshot.tail.as_str(),
                                        )
                                        .len();
                                        if let Ok(mut cache) = results_cache.lock() {
                                            cache.insert(
                                                s.id.clone(),
                                                (seq_now, count, std::time::Instant::now()),
                                            );
                                        }
                                        count
                                    }
                                    Err(_) => 0,
                                },
                            };
                            row["approval_pending"] = json!(pending);
                            row["results_count"] = json!(results_count);
                        }
                        row
                    };
                    let mut list: Vec<Value> = sessions.into_iter().map(&mut describe).collect();
                    if let Ok(interrupted) = manager.interrupted() {
                        list.extend(interrupted.into_iter().map(&mut describe));
                    }
                    // 已退出的历史会话补在后面（标 historical，前端可区分）
                    let known: std::collections::HashSet<String> = list
                        .iter()
                        .filter_map(|row| row["id"].as_str().map(str::to_string))
                        .collect();
                    for row in historical {
                        let id = row["id"].as_str().unwrap_or("").to_string();
                        if !known.contains(&id) {
                            list.push(row);
                        }
                    }
                    json!({"ok": true, "sessions": list})
                }
                Err(err) => error_json(&err),
            })
        }
        "resume" => {
            let session = request.get("session").and_then(Value::as_str).unwrap_or("");
            Outcome::Reply(match manager.resume(session) {
                Ok(new_id) => json!({"ok": true, "session": new_id, "resumed_from": session}),
                Err(err) => error_json(&err),
            })
        }
        other => Outcome::Reply(json!({"ok": false, "error": format!("unknown cmd: {other}")})),
    }
}

/// NDJSON socket handler（Unix socket / TCP）。
pub(crate) fn handle<S: Read + Write + Send + 'static>(
    mut stream: S,
    manager: Arc<SessionManager>,
    auth: Arc<Auth>,
    plugins: Arc<PluginManager>,
    secrets: Arc<Secrets>,
    require_auth: bool,
) {
    let mut authed = !require_auth;
    let mut buf = Vec::new();
    loop {
        let line = match read_line(&mut stream, &mut buf) {
            Ok(Some(line)) => line,
            _ => return,
        };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let request: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(err) => {
                if send(
                    &mut stream,
                    &json!({"ok": false, "error": format!("bad json: {err}")}),
                )
                .is_err()
                {
                    return;
                }
                continue;
            }
        };
        match execute(
            &request,
            &manager,
            &auth,
            &plugins,
            &secrets,
            &mut authed,
            require_auth,
        ) {
            Outcome::Reply(reply) => {
                if send(&mut stream, &reply).is_err() {
                    return;
                }
            }
            Outcome::Stream { reply, events } => {
                if send(&mut stream, &reply).is_err() {
                    return;
                }
                // 订阅连接独占：只推送事件，不再处理命令
                for record in events {
                    let payload = json!({"type": "event", "record": record});
                    if send(&mut stream, &payload).is_err() {
                        return;
                    }
                }
                return;
            }
        }
    }
}
