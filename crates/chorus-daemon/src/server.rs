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

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut socket: Option<PathBuf> = None;
    let mut tcp: Option<String> = None;
    let mut bootstrap_token: Option<String> = None;
    let mut data_dir = PathBuf::from("./.chorus-data");
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--socket" => socket = Some(PathBuf::from(args.next().ok_or("--socket 需要参数")?)),
            "--tcp" => tcp = Some(args.next().ok_or("--tcp 需要参数")?),
            "--token" => bootstrap_token = Some(args.next().ok_or("--token 需要参数")?),
            "--data-dir" => data_dir = PathBuf::from(args.next().ok_or("--data-dir 需要参数")?),
            other => return Err(format!("未知参数: {other}").into()),
        }
    }
    if socket.is_none() && tcp.is_none() {
        return Err("至少需要 --socket 或 --tcp 之一".into());
    }

    let manager = Arc::new(SessionManager::new(&data_dir)?);
    let auth = Arc::new(Auth::open(&data_dir)?);
    let plugins = Arc::new(PluginManager::load(&data_dir.join("plugins")));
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
        threads.push(std::thread::spawn(move || {
            for stream in listener.incoming() {
                match stream {
                    Ok(stream) => {
                        let manager = Arc::clone(&manager);
                        let auth = Arc::clone(&auth_for_unix);
                        let plugins = Arc::clone(&plugins_for_unix);
                        std::thread::spawn(move || handle(stream, manager, auth, plugins, false));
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
        threads.push(std::thread::spawn(move || {
            for stream in listener.incoming() {
                match stream {
                    Ok(stream) => {
                        stream.set_nodelay(true).ok();
                        let manager = Arc::clone(&manager);
                        let auth = Arc::clone(&auth_for_tcp);
                        let plugins = Arc::clone(&plugins_for_tcp);
                        std::thread::spawn(move || handle(stream, manager, auth, plugins, true));
                    }
                    Err(err) => eprintln!("tcp accept error: {err}"),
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

fn handle<S: Read + Write + Send + 'static>(
    mut stream: S,
    manager: Arc<SessionManager>,
    auth: Arc<Auth>,
    plugins: Arc<PluginManager>,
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
                let _ = send(
                    &mut stream,
                    &json!({"ok": false, "error": format!("bad json: {err}")}),
                );
                continue;
            }
        };
        let cmd = request.get("cmd").and_then(Value::as_str).unwrap_or("");
        if require_auth && !authed && cmd != "hello" && cmd != "pair" {
            if send(&mut stream, &json!({"ok": false, "error": "unauthorized"})).is_err() {
                return;
            }
            continue;
        }
        match cmd {
            "hello" => {
                let token = request.get("token").and_then(Value::as_str).unwrap_or("");
                if auth.verify(token) {
                    authed = true;
                    if send(&mut stream, &json!({"ok": true, "authenticated": true})).is_err() {
                        return;
                    }
                } else if send(&mut stream, &json!({"ok": false, "error": "unauthorized"})).is_err()
                {
                    return;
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
                        authed = true;
                        if send(&mut stream, &json!({"ok": true, "token": token})).is_err() {
                            return;
                        }
                    }
                    Err(err) => {
                        if send(&mut stream, &json!({"ok": false, "error": err.to_string()}))
                            .is_err()
                        {
                            return;
                        }
                    }
                }
            }
            "ping" => {
                if send(&mut stream, &json!({"ok": true})).is_err() {
                    return;
                }
            }
            "create" => {
                let program = request
                    .get("program")
                    .and_then(Value::as_str)
                    .unwrap_or("sh");
                let args: Vec<String> = request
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
                let workspace = request
                    .get("workspace")
                    .and_then(Value::as_str)
                    .unwrap_or(".");
                let mut spec = PtySpawn::new(program, args);
                spec.cwd = request
                    .get("cwd")
                    .and_then(Value::as_str)
                    .map(PathBuf::from);
                let reply = match manager.create(spec, agent, workspace) {
                    Ok(id) => json!({"ok": true, "session": id}),
                    Err(err) => error_json(&err),
                };
                if send(&mut stream, &reply).is_err() {
                    return;
                }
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
                        if send(&mut stream, &json!({"ok": true, "replay": replay})).is_err() {
                            return;
                        }
                        // 订阅连接独占：只推送事件，不再处理命令
                        std::thread::spawn(move || {
                            for record in rx {
                                let payload = json!({"type": "event", "record": record});
                                if send(&mut stream, &payload).is_err() {
                                    break;
                                }
                            }
                        });
                        return;
                    }
                    Err(err) => {
                        if send(&mut stream, &error_json(&err)).is_err() {
                            return;
                        }
                    }
                }
            }
            "input" => {
                let session = request.get("session").and_then(Value::as_str).unwrap_or("");
                let data = request.get("data").and_then(Value::as_str).unwrap_or("");
                let reply = match manager.write(session, data.as_bytes()) {
                    Ok(()) => json!({"ok": true}),
                    Err(err) => error_json(&err),
                };
                if send(&mut stream, &reply).is_err() {
                    return;
                }
            }
            "resize" => {
                let session = request.get("session").and_then(Value::as_str).unwrap_or("");
                let rows = request.get("rows").and_then(Value::as_u64).unwrap_or(24) as u16;
                let cols = request.get("cols").and_then(Value::as_u64).unwrap_or(80) as u16;
                let reply = match manager.resize(session, rows, cols) {
                    Ok(()) => json!({"ok": true}),
                    Err(err) => error_json(&err),
                };
                if send(&mut stream, &reply).is_err() {
                    return;
                }
            }
            "kill" => {
                let session = request.get("session").and_then(Value::as_str).unwrap_or("");
                let reply = match manager.terminate(session) {
                    Ok(()) => json!({"ok": true}),
                    Err(err) => error_json(&err),
                };
                if send(&mut stream, &reply).is_err() {
                    return;
                }
            }
            "devices" => {
                let reply = json!({"ok": true, "devices": auth.devices()});
                if send(&mut stream, &reply).is_err() {
                    return;
                }
            }
            "device-revoke" => {
                let id = request.get("id").and_then(Value::as_str).unwrap_or("");
                let reply = match auth.revoke(id) {
                    Ok(remaining) => json!({"ok": true, "remaining": remaining}),
                    Err(err) => json!({"ok": false, "error": err.to_string()}),
                };
                if send(&mut stream, &reply).is_err() {
                    return;
                }
            }
            "plugins" => {
                let reply = json!({"ok": true, "plugins": plugins.list()});
                if send(&mut stream, &reply).is_err() {
                    return;
                }
            }
            "plugin-run" => {
                let id = request.get("id").and_then(Value::as_str).unwrap_or("");
                let reply = match plugins.run(id) {
                    Ok(code) => json!({"ok": true, "result": code}),
                    Err(err) => json!({"ok": false, "error": err}),
                };
                if send(&mut stream, &reply).is_err() {
                    return;
                }
            }
            "list" => {
                let reply = match manager.list() {
                    Ok(sessions) => {
                        let list: Vec<Value> = sessions
                            .into_iter()
                            .map(|s| {
                                json!({"id": s.id, "agent": s.agent, "workspace": s.workspace,
                                       "pid": s.pid, "exit_code": s.exit_code})
                            })
                            .collect();
                        json!({"ok": true, "sessions": list})
                    }
                    Err(err) => error_json(&err),
                };
                if send(&mut stream, &reply).is_err() {
                    return;
                }
            }
            other => {
                if send(
                    &mut stream,
                    &json!({"ok": false, "error": format!("unknown cmd: {other}")}),
                )
                .is_err()
                {
                    return;
                }
            }
        }
    }
}
