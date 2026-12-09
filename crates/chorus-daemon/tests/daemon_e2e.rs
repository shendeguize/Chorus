//! daemon（Unix socket）端到端：经 chorus-client 完成创建/订阅/输入/退出，并验证重启后回放。

#![cfg(unix)]

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use chorus_client::DaemonClient;
use chorus_proto::Event;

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
            .stderr(Stdio::inherit())
            .spawn()
            .expect("spawn daemon");
        let stdout = child.stdout.take().expect("stdout");
        let mut line = String::new();
        BufReader::new(stdout).read_line(&mut line).expect("READY");
        assert!(line.starts_with("READY"), "daemon 应打印 READY: {line:?}");
        Self { child }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn tmp(name: &str) -> PathBuf {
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

fn collect_until(
    replay: &[chorus_proto::EventRecord],
    rx: &std::sync::mpsc::Receiver<chorus_proto::EventRecord>,
    needle: &str,
    timeout: Duration,
) -> String {
    let mut text = String::new();
    for record in replay {
        if let Event::PtyChunk { data, .. } = &record.event {
            text.push_str(&String::from_utf8_lossy(data));
        }
    }
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline && !text.contains(needle) {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(record) => {
                if let Event::PtyChunk { data, .. } = &record.event {
                    text.push_str(&String::from_utf8_lossy(data));
                }
            }
            Err(_) => continue,
        }
    }
    text
}

#[test]
fn daemon_session_and_restart_replay() {
    let dir = tmp("run");
    std::fs::create_dir_all(&dir).expect("dir");
    let socket = dir.join("d.sock");
    let data = dir.join("data");

    let daemon = Daemon::start(&socket, &data);
    let mut client = DaemonClient::connect_unix(&socket).expect("connect");
    client.ping().expect("ping");

    let id = client
        .create(
            "sh",
            &[
                "-c".to_string(),
                "printf 'ready\\n'; read line; printf 'echo:%s\\n' \"$line\"; exit 7".to_string(),
            ],
            "fake-agent",
            "/tmp/workspace",
        )
        .expect("create");

    let (replay, rx) = client.subscribe(&id, 0).expect("subscribe");
    assert!(!replay.is_empty(), "应至少有 SessionCreated/AgentSpawned");

    let text = collect_until(&replay, &rx, "ready", Duration::from_secs(5));
    assert!(text.contains("ready"), "text={text:?}");

    client.input(&id, "ping\n").expect("input");
    let text = collect_until(&[], &rx, "echo:ping", Duration::from_secs(5));
    assert!(text.contains("echo:ping"), "text={text:?}");

    // 退出事件
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut exit_code = None;
    while Instant::now() < deadline && exit_code.is_none() {
        if let Ok(record) = rx.recv_timeout(Duration::from_millis(100))
            && let Event::SessionExited { code, .. } = record.event
        {
            exit_code = Some(code);
        }
    }
    assert_eq!(exit_code, Some(7));

    let log_file = data.join(format!("{id}.log"));
    assert!(log_file.exists(), "日志文件应存在: {log_file:?}");

    drop(client);
    drop(daemon);

    // 重启：同一数据目录、新 socket，冷会话只回放
    let socket2 = dir.join("d2.sock");
    let daemon2 = Daemon::start(&socket2, &data);
    let mut client2 = DaemonClient::connect_unix(&socket2).expect("connect2");
    let (replay2, rx2) = client2.subscribe(&id, 0).expect("cold subscribe");
    assert!(
        replay2.len() >= 4,
        "重启后应能回放完整事件流，实际 {}",
        replay2.len()
    );
    assert!(matches!(replay2[0].event, Event::SessionCreated { .. }));
    assert!(
        replay2
            .iter()
            .any(|r| matches!(r.event, Event::SessionExited { code: 7, .. })),
        "回放应含退出码 7"
    );
    assert!(rx2.recv().is_err(), "冷会话实时通道应关闭");

    drop(client2);
    drop(daemon2);
    std::fs::remove_dir_all(dir).ok();
}
