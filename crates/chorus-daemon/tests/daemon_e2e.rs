//! daemon 端到端：Unix socket 控制面 → 真实 PTY 会话 → 事件流 → 重启后回放。

#![cfg(unix)]

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

struct Daemon {
    child: Child,
}

impl Daemon {
    fn start(socket: &Path, data_dir: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_chorus-daemon"))
            .arg("--socket")
            .arg(socket)
            .arg("--data-dir")
            .arg(data_dir)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn daemon");
        let stdout = child.stdout.take().expect("stdout");
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        reader.read_line(&mut line).expect("read READY");
        assert!(
            line.starts_with("READY"),
            "daemon 应打印 READY，实际: {line:?}"
        );
        Self { child }
    }

    fn stop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Client {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
}

impl Client {
    fn connect(socket: &Path) -> Self {
        let stream = UnixStream::connect(socket).expect("connect socket");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("timeout");
        let writer = stream.try_clone().expect("clone");
        Self {
            reader: BufReader::new(stream),
            writer,
        }
    }

    fn send(&mut self, value: Value) {
        writeln!(self.writer, "{value}").expect("send");
        self.writer.flush().expect("flush");
    }

    fn recv(&mut self) -> Value {
        let mut line = String::new();
        self.reader.read_line(&mut line).expect("recv line");
        serde_json::from_str(&line).expect("parse json")
    }
}

fn tmp(name: &str) -> PathBuf {
    // Unix domain socket 路径在 macOS 上有 ~104 字节上限，这里用短路径
    PathBuf::from(format!(
        "/tmp/ce2e-{}-{}-{name}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
            % 1_000_000
    ))
}

/// ByteBuf 在 JSON 里是 u8 数组，这里还原成字节。
fn bytes_of(value: &Value) -> Option<Vec<u8>> {
    value.as_array().map(|items| {
        items
            .iter()
            .filter_map(|item| item.as_u64().map(|n| n as u8))
            .collect()
    })
}

/// 从订阅响应开始收集事件，直到 PTY 文本包含 `needle` 或出现退出事件。
fn collect_text(client: &mut Client, replay: &[Value], needle: &str, timeout: Duration) -> String {
    let mut text = String::new();
    for rec in replay {
        if let Some(data) = rec.pointer("/event/PtyChunk/data").and_then(bytes_of) {
            text.push_str(&String::from_utf8_lossy(&data));
        }
    }
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline && !text.contains(needle) {
        let value = client.recv();
        if value.get("type").and_then(Value::as_str) == Some("event") {
            let record = &value["record"];
            if let Some(data) = record.pointer("/event/PtyChunk/data").and_then(bytes_of) {
                text.push_str(&String::from_utf8_lossy(&data));
            }
            if record.pointer("/event/SessionExited").is_some() {
                break;
            }
        }
    }
    text
}

/// 读取事件直到出现 SessionExited，返回其 code。
fn wait_exit(client: &mut Client, timeout: Duration) -> i64 {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        let value = client.recv();
        if value.get("type").and_then(Value::as_str) == Some("event")
            && let Some(exit) = value.pointer("/record/event/SessionExited")
        {
            return exit.get("code").and_then(Value::as_i64).unwrap_or(-1);
        }
    }
    panic!("等待 SessionExited 超时");
}

#[test]
fn daemon_session_and_restart_replay() {
    let dir = tmp("run");
    std::fs::create_dir_all(&dir).expect("dir");
    let socket = dir.join("d.sock");
    let data = dir.join("data");

    let mut daemon = Daemon::start(&socket, &data);
    let mut client = Client::connect(&socket);

    client.send(json!({"cmd":"ping"}));
    assert_eq!(client.recv()["ok"], true);

    client.send(json!({
        "cmd": "create",
        "program": "sh",
        "args": ["-c", "printf 'ready\\n'; read line; printf 'echo:%s\\n' \"$line\"; exit 7"],
        "agent": "fake-agent",
        "workspace": "/tmp/workspace"
    }));
    let created = client.recv();
    assert_eq!(created["ok"], true, "create 失败: {created}");
    let session = created["session"].as_str().expect("session id").to_string();
    assert!(!session.is_empty());

    client.send(json!({"cmd":"subscribe","session":session,"from":0}));
    let sub = client.recv();
    assert_eq!(sub["ok"], true, "subscribe 失败: {sub}");
    let replay = sub["replay"].as_array().cloned().unwrap_or_default();
    assert!(
        !replay.is_empty(),
        "应至少有 SessionCreated/AgentSpawned 回放"
    );

    let text = collect_text(&mut client, &replay, "ready", Duration::from_secs(5));
    assert!(text.contains("ready"), "实际输出: {text:?}");

    client.send(json!({"cmd":"input","session":session,"data":"ping\n"}));
    let text = collect_text(&mut client, &[], "echo:ping", Duration::from_secs(5));
    assert!(text.contains("echo:ping"), "实际输出: {text:?}");

    let code = wait_exit(&mut client, Duration::from_secs(5));
    assert_eq!(code, 7, "退出码应保真");

    let log_file = data.join(format!("{session}.log"));
    assert!(log_file.exists(), "日志文件应存在: {log_file:?}");

    drop(client);
    daemon.stop();

    // 重启：同一数据目录，新的 socket
    let socket2 = dir.join("d2.sock");
    let mut daemon2 = Daemon::start(&socket2, &data);
    let mut client2 = Client::connect(&socket2);
    client2.send(json!({"cmd":"subscribe","session":session,"from":0}));
    let sub2 = client2.recv();
    assert_eq!(sub2["ok"], true, "重启后 subscribe 失败: {sub2}");
    let replay2 = sub2["replay"].as_array().cloned().unwrap_or_default();
    assert!(
        replay2.len() >= 4,
        "重启后应能回放完整事件流，实际 {} 条",
        replay2.len()
    );
    let has_created = replay2
        .iter()
        .any(|r| r.pointer("/event/SessionCreated").is_some());
    let has_exit = replay2.iter().any(|r| {
        r.pointer("/event/SessionExited/code")
            .and_then(Value::as_i64)
            == Some(7)
    });
    assert!(has_created, "回放应包含 SessionCreated");
    assert!(has_exit, "回放应包含退出码 7 的 SessionExited");

    drop(client2);
    daemon2.stop();
    std::fs::remove_dir_all(&dir).ok();
}
