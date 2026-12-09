//! TCP 传输端到端：daemon 监听随机端口，客户端经 TCP 完成创建/订阅/输入/终止。

#![cfg(unix)]

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use chorus_client::DaemonClient;
use chorus_proto::Event;

struct Daemon {
    child: Child,
    addr: String,
}

impl Daemon {
    fn start(data_dir: &std::path::Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_chorus-daemon"))
            .arg("--tcp")
            .arg("127.0.0.1:0")
            .arg("--data-dir")
            .arg(data_dir)
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("spawn daemon");
        let stdout = child.stdout.take().expect("stdout");
        let mut line = String::new();
        BufReader::new(stdout).read_line(&mut line).expect("READY");
        let addr = line
            .trim()
            .strip_prefix("READY ")
            .expect("READY 前缀")
            .to_string();
        Self { child, addr }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn tmp(name: &str) -> std::path::PathBuf {
    std::path::PathBuf::from(format!(
        "/tmp/ctcp-{}-{}-{name}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
            % 1_000_000
    ))
}

#[test]
fn tcp_control_plane_roundtrip() {
    let dir = tmp("run");
    std::fs::create_dir_all(&dir).expect("dir");
    let daemon = Daemon::start(&dir);
    assert!(
        daemon.addr.starts_with("127.0.0.1:"),
        "addr={}",
        daemon.addr
    );

    let mut client = DaemonClient::connect_tcp(daemon.addr.clone()).expect("connect tcp");
    client.ping().expect("ping");

    let id = client
        .create("cat", &[], "fake-agent", "/tmp/workspace")
        .expect("create");
    let sessions = client.list().expect("list");
    assert!(sessions.iter().any(|s| s.id == id && s.exit_code.is_none()));

    let (replay, rx) = client.subscribe(&id, 0).expect("subscribe");
    assert!(!replay.is_empty());

    client.input(&id, "hello-tcp\n").expect("input");
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut text = String::new();
    for record in &replay {
        if let Event::PtyChunk { data, .. } = &record.event {
            text.push_str(&String::from_utf8_lossy(data));
        }
    }
    while Instant::now() < deadline && !text.contains("hello-tcp") {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(record) => {
                if let Event::PtyChunk { data, .. } = &record.event {
                    text.push_str(&String::from_utf8_lossy(data));
                }
            }
            Err(_) => continue,
        }
    }
    assert!(text.contains("hello-tcp"), "text={text:?}");

    client.kill(&id).expect("kill");
    std::fs::remove_dir_all(&dir).ok();
}
