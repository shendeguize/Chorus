//! 回归测试：会话空闲一段时间后写入输入仍应到达 PTY（曾出现「延迟输入丢失」）。

#![cfg(unix)]

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use chorus_client::DaemonClient;
use chorus_proto::{Event, EventRecord};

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
        let mut line = String::new();
        BufReader::new(child.stdout.take().expect("stdout"))
            .read_line(&mut line)
            .expect("READY");
        assert!(line.starts_with("READY"));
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
        "/tmp/cinp-{}-{}-{name}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
            % 1_000_000
    ))
}

fn wait_for(
    rx: &std::sync::mpsc::Receiver<EventRecord>,
    needle: &str,
    timeout: Duration,
) -> String {
    let mut text = String::new();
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
fn input_after_idle_is_delivered() {
    let dir = tmp("run");
    std::fs::create_dir_all(&dir).expect("dir");
    let socket = dir.join("d.sock");
    let daemon = Daemon::start(&socket, &dir.join("data"));
    let mut client = DaemonClient::connect_unix(&socket).expect("connect");

    let id = client.create("cat", &[], "shell", "/tmp").expect("create");
    let (_, rx) = client.subscribe(&id, 0).expect("subscribe");
    // 空闲 1 秒后再写：复现「延迟输入丢失」
    std::thread::sleep(Duration::from_secs(1));
    client.input(&id, "late-input\n").expect("input");
    let text = wait_for(&rx, "late-input", Duration::from_secs(3));
    assert!(text.contains("late-input"), "text={text:?}");

    client.kill(&id).expect("kill");
    drop(daemon);
    std::fs::remove_dir_all(dir).ok();
}

/// 事件推送时延：订阅连接收到 PTY 回显的耗时应在预算内（不含 CLI 进程启动/文件轮询）。
#[test]
fn event_delivery_latency_is_bounded() {
    let dir = tmp("latency");
    std::fs::create_dir_all(&dir).expect("dir");
    let socket = dir.join("d.sock");
    let daemon = Daemon::start(&socket, &dir.join("data"));
    let mut client = DaemonClient::connect_unix(&socket).expect("connect");

    let id = client.create("cat", &[], "shell", "/tmp").expect("create");
    let (_, rx) = client.subscribe(&id, 0).expect("subscribe");
    // 先等会话启动输出，避免把 spawn 开销计入时延
    std::thread::sleep(Duration::from_millis(300));

    let marker = "latency-marker";
    let mut samples = Vec::new();
    for round in 0..5 {
        let payload = format!("{marker}-{round}\n");
        let started = Instant::now();
        client.input(&id, &payload).expect("input");
        let mut matched = false;
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(record) => {
                    if let Event::PtyChunk { data, .. } = &record.event {
                        let text = String::from_utf8_lossy(data);
                        if text.contains(&format!("{marker}-{round}")) {
                            matched = true;
                            break;
                        }
                    }
                }
                Err(_) => continue,
            }
        }
        assert!(matched, "第 {round} 轮未收到回显事件");
        samples.push(started.elapsed());
    }

    let mut sorted: Vec<u128> = samples.iter().map(Duration::as_millis).collect();
    sorted.sort_unstable();
    let avg = sorted.iter().sum::<u128>() / sorted.len() as u128;
    let p50 = sorted[sorted.len() / 2];
    let p95_index = ((sorted.len() as f64) * 0.95).ceil() as usize;
    let p95 = sorted[(p95_index.saturating_sub(1)).min(sorted.len() - 1)];
    let worst = samples.iter().max().copied().unwrap_or_default();
    println!(
        "event delivery avg={avg}ms p50={p50}ms p95={p95}ms worst={worst:?} samples={samples:?}"
    );
    assert!(
        worst < Duration::from_millis(250),
        "事件回显时延应 <250ms，最差 {worst:?}（avg={avg}ms p95={p95}ms）"
    );
    assert!(p95 < 100, "p95 应 <100ms，实际 {p95}ms");

    client.kill(&id).expect("kill");
    drop(daemon);
    std::fs::remove_dir_all(dir).ok();
}
