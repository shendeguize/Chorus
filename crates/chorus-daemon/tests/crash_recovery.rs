//! 崩溃恢复：daemon 被 SIGKILL 后重启，事件日志只丢尾部未落盘部分，回放保持完整前缀。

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
        assert!(line.starts_with("READY"));
        Self { child }
    }

    fn kill_hard(&mut self) {
        // SIGKILL：不给 daemon 任何清理机会
        let _ = self.child.kill();
        let _ = self.child.wait();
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
        "/tmp/ccrash-{}-{}-{name}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
            % 1_000_000
    ))
}

#[test]
fn daemon_sigkill_then_replay_keeps_complete_prefix() {
    let dir = tmp("run");
    std::fs::create_dir_all(&dir).expect("dir");
    let socket = dir.join("d.sock");
    let data = dir.join("data");

    let mut daemon = Daemon::start(&socket, &data);
    let mut client = DaemonClient::connect_unix(&socket).expect("connect");
    let id = client
        .create(
            "sh",
            &[
                "-c".to_string(),
                "for i in $(seq 1 60); do echo line$i; sleep 0.02; done".to_string(),
            ],
            "crash-test",
            "/tmp/workspace",
        )
        .expect("create");
    let (replay, rx) = client.subscribe(&id, 0).expect("subscribe");

    // 等到至少第 5 行输出
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut text = String::new();
    for record in &replay {
        if let Event::PtyChunk { data, .. } = &record.event {
            text.push_str(&String::from_utf8_lossy(data));
        }
    }
    while Instant::now() < deadline && !text.contains("line5") {
        if let Ok(record) = rx.recv_timeout(Duration::from_millis(100))
            && let Event::PtyChunk { data, .. } = &record.event
        {
            text.push_str(&String::from_utf8_lossy(data));
        }
    }
    assert!(text.contains("line5"), "text={text:?}");

    // 硬杀 daemon（SIGKILL），随后重启
    daemon.kill_hard();
    drop(client);

    let socket2 = dir.join("d2.sock");
    let _daemon2 = Daemon::start(&socket2, &data);
    let mut client2 = DaemonClient::connect_unix(&socket2).expect("connect2");
    let (replay2, _rx2) = client2.subscribe(&id, 0).expect("cold subscribe");

    assert!(!replay2.is_empty(), "崩溃后应至少能回放前缀事件");
    assert!(matches!(replay2[0].event, Event::SessionCreated { .. }));
    // seq 必须连续（半帧已被丢弃）
    let seqs: Vec<u64> = replay2.iter().map(|r| r.seq).collect();
    assert_eq!(
        seqs,
        (1..=replay2.len() as u64).collect::<Vec<_>>(),
        "seq 应连续"
    );
    // 前缀里应包含一部分 PTY 输出
    let joined: String = replay2
        .iter()
        .filter_map(|r| match &r.event {
            Event::PtyChunk { data, .. } => Some(String::from_utf8_lossy(data).into_owned()),
            _ => None,
        })
        .collect();
    assert!(joined.contains("line1"), "prefix={joined:?}");

    std::fs::remove_dir_all(dir).ok();
}
