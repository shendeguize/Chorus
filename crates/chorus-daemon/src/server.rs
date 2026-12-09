//! Unix socket NDJSON 控制面实现。

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use chorus_core::{CoreError, SessionManager};
use chorus_host::PtySpawn;
use serde_json::{Value, json};

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut socket = PathBuf::from("/tmp/chorus.sock");
    let mut data_dir = PathBuf::from("./.chorus-data");
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--socket" => socket = PathBuf::from(args.next().ok_or("--socket 需要参数")?),
            "--data-dir" => data_dir = PathBuf::from(args.next().ok_or("--data-dir 需要参数")?),
            other => return Err(format!("未知参数: {other}").into()),
        }
    }

    let manager = Arc::new(SessionManager::new(&data_dir)?);
    if socket.exists() {
        std::fs::remove_file(&socket)?;
    }
    let listener = UnixListener::bind(&socket)?;
    println!("READY {}", socket.display());
    std::io::stdout().flush()?;

    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                let manager = Arc::clone(&manager);
                std::thread::spawn(move || {
                    if let Err(err) = handle(stream, manager) {
                        eprintln!("connection error: {err}");
                    }
                });
            }
            Err(err) => eprintln!("accept error: {err}"),
        }
    }
    Ok(())
}

fn write_line(writer: &Arc<Mutex<UnixStream>>, value: &Value) -> std::io::Result<()> {
    let mut stream = writer
        .lock()
        .map_err(|_| std::io::Error::other("writer poisoned"))?;
    writeln!(stream, "{value}")?;
    stream.flush()
}

fn error_json(err: &CoreError) -> Value {
    json!({"ok": false, "error": err.to_string()})
}

fn handle(stream: UnixStream, manager: Arc<SessionManager>) -> std::io::Result<()> {
    let reader = BufReader::new(stream.try_clone()?);
    let writer = Arc::new(Mutex::new(stream));

    for line in reader.lines() {
        let line = line?;
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let request: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(err) => {
                write_line(
                    &writer,
                    &json!({"ok": false, "error": format!("bad json: {err}")}),
                )?;
                continue;
            }
        };
        let cmd = request.get("cmd").and_then(Value::as_str).unwrap_or("");
        match cmd {
            "ping" => write_line(&writer, &json!({"ok": true}))?,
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
                match manager.create(spec, agent, workspace) {
                    Ok(id) => write_line(&writer, &json!({"ok": true, "session": id}))?,
                    Err(err) => write_line(&writer, &error_json(&err))?,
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
                        write_line(&writer, &json!({"ok": true, "replay": replay}))?;
                        // 事件流放到独立线程，避免阻塞同一连接上的后续命令
                        let stream_writer = Arc::clone(&writer);
                        std::thread::spawn(move || {
                            for record in rx {
                                let payload = json!({"type": "event", "record": record});
                                if write_line(&stream_writer, &payload).is_err() {
                                    break;
                                }
                            }
                        });
                    }
                    Err(err) => write_line(&writer, &error_json(&err))?,
                }
            }
            "input" => {
                let session = request.get("session").and_then(Value::as_str).unwrap_or("");
                let data = request.get("data").and_then(Value::as_str).unwrap_or("");
                match manager.write(session, data.as_bytes()) {
                    Ok(()) => write_line(&writer, &json!({"ok": true}))?,
                    Err(err) => write_line(&writer, &error_json(&err))?,
                }
            }
            "resize" => {
                let session = request.get("session").and_then(Value::as_str).unwrap_or("");
                let rows = request.get("rows").and_then(Value::as_u64).unwrap_or(24) as u16;
                let cols = request.get("cols").and_then(Value::as_u64).unwrap_or(80) as u16;
                match manager.resize(session, rows, cols) {
                    Ok(()) => write_line(&writer, &json!({"ok": true}))?,
                    Err(err) => write_line(&writer, &error_json(&err))?,
                }
            }
            "kill" => {
                let session = request.get("session").and_then(Value::as_str).unwrap_or("");
                match manager.terminate(session) {
                    Ok(()) => write_line(&writer, &json!({"ok": true}))?,
                    Err(err) => write_line(&writer, &error_json(&err))?,
                }
            }
            "list" => match manager.list() {
                Ok(sessions) => {
                    let list: Vec<Value> = sessions
                        .into_iter()
                        .map(|s| {
                            json!({"id": s.id, "agent": s.agent, "workspace": s.workspace,
                                   "pid": s.pid, "exit_code": s.exit_code})
                        })
                        .collect();
                    write_line(&writer, &json!({"ok": true, "sessions": list}))?;
                }
                Err(err) => write_line(&writer, &error_json(&err))?,
            },
            other => write_line(
                &writer,
                &json!({"ok": false, "error": format!("unknown cmd: {other}")}),
            )?,
        }
    }
    Ok(())
}
