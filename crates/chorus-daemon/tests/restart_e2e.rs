//! daemon 重启恢复：未正常结束的会话被标记 interrupted，可 `resume` 重新拉起。

#![cfg(unix)]

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use chorus_client::DaemonClient;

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

    fn crash(mut self) {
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
        "/tmp/crestart-{}-{}-{name}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
            % 1_000_000
    ))
}

#[test]
fn restart_marks_interrupted_and_resume_revives_session() {
    let dir = tmp("run");
    std::fs::create_dir_all(&dir).expect("dir");
    let socket = dir.join("d.sock");

    let daemon = Daemon::start(&socket, &dir);
    let mut client = DaemonClient::connect_unix(&socket).expect("connect");
    let session = client
        .create(
            "sh",
            &[
                "-c".to_string(),
                "printf 'started\\n'; while read line; do printf 'echo:%s\\n' \"$line\"; done"
                    .to_string(),
            ],
            "shell",
            "/tmp",
        )
        .expect("create");
    // 等后台 flush 落盘（单条输出也能在崩溃后从日志恢复）
    std::thread::sleep(Duration::from_millis(300));
    daemon.crash();

    // 重启同一 data dir
    let daemon = Daemon::start(&socket, &dir);
    let mut client = DaemonClient::connect_unix(&socket).expect("reconnect");
    let list = client.list().expect("list");
    let row = list
        .iter()
        .find(|row| row.id == session)
        .unwrap_or_else(|| panic!("重启后应能列出旧会话: {list:?}"));
    assert!(row.interrupted, "旧会话应标记 interrupted: {row:?}");

    // 中断会话的 snapshot 仍可读到崩溃前已 flush 的输出
    let snapshot = client
        .snapshot(&session, 4096)
        .expect("snapshot interrupted");
    assert!(
        snapshot["tail"].as_str().unwrap_or("").contains("started"),
        "中断会话快照应含崩溃前输出: {snapshot}"
    );

    let resumed = client.resume(&session).expect("resume");
    assert_ne!(resumed, session);
    let list = client.list().expect("list2");
    assert!(
        list.iter()
            .any(|row| row.id == resumed && !row.interrupted && row.exit_code.is_none()),
        "resume 后应有运行中的新会话: {list:?}"
    );

    // 恢复后的会话可交互
    let (replay, rx) = client.subscribe(&resumed, 0).expect("subscribe");
    let mut text: String = replay
        .iter()
        .filter_map(|record| match &record.event {
            chorus_proto::Event::PtyChunk { data, .. } => {
                Some(String::from_utf8_lossy(data).into_owned())
            }
            _ => None,
        })
        .collect();
    client.input(&resumed, "hello-resume\n").expect("input");
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline && !text.contains("echo:hello-resume") {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(record) => {
                if let chorus_proto::Event::PtyChunk { data, .. } = &record.event {
                    text.push_str(&String::from_utf8_lossy(data));
                }
            }
            Err(_) => continue,
        }
    }
    assert!(
        text.contains("echo:hello-resume"),
        "resume 会话未回显: {text}"
    );

    drop(client);
    drop(daemon);
    std::fs::remove_dir_all(dir).ok();
}
