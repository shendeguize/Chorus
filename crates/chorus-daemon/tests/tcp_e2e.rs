//! TCP 鉴权与端到端：未认证拒绝 → 配对码换 token → 正常控制 → 重启后 token 仍有效。

#![cfg(unix)]

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use chorus_client::DaemonClient;
use chorus_proto::Event;

struct Daemon {
    child: Child,
    addr: String,
    pairing: String,
}

impl Daemon {
    fn start(data_dir: &std::path::Path, token: Option<&str>) -> Self {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_chorus-daemon"));
        cmd.arg("--tcp").arg("127.0.0.1:0");
        if let Some(token) = token {
            cmd.arg("--token").arg(token);
        }
        let mut child = cmd
            .arg("--data-dir")
            .arg(data_dir)
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("spawn daemon");
        let stdout = child.stdout.take().expect("stdout");
        let mut reader = BufReader::new(stdout);
        let mut addr = None;
        let mut pairing = None;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && (addr.is_none() || pairing.is_none()) {
            let mut line = String::new();
            if reader.read_line(&mut line).expect("read line") == 0 {
                break;
            }
            let line = line.trim();
            if let Some(rest) = line.strip_prefix("READY ") {
                addr = Some(rest.to_string());
            } else if let Some(rest) = line.strip_prefix("PAIRING ") {
                pairing = Some(rest.to_string());
            }
        }
        Self {
            child,
            addr: addr.expect("READY"),
            pairing: pairing.expect("PAIRING"),
        }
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
fn tcp_requires_auth_and_pairs() {
    let dir = tmp("run");
    std::fs::create_dir_all(&dir).expect("dir");
    let daemon = Daemon::start(&dir, None);
    assert_eq!(daemon.pairing.len(), 6, "配对码应为 6 位");

    // 未认证：命令被拒绝
    let mut client = DaemonClient::connect_tcp(daemon.addr.clone()).expect("connect");
    assert!(client.ping().is_err(), "未认证 ping 应失败");
    assert!(
        client.create("sh", &[], "x", "/tmp").is_err(),
        "未认证 create 应失败"
    );

    // 错误 token 被拒绝
    let mut bad = DaemonClient::connect_tcp(daemon.addr.clone()).expect("connect bad");
    assert!(bad.authenticate("wrong-token").is_err());

    // 用配对码换 token
    let token = client.pair(&daemon.pairing, "test-device").expect("pair");
    assert_eq!(token.len(), 64, "设备 token 应为 32 字节 hex");
    client.ping().expect("认证后 ping 应成功");

    // 正常业务
    let id = client
        .create("cat", &[], "fake-agent", "/tmp/workspace")
        .expect("create");
    let sessions = client.list().expect("list");
    assert!(sessions.iter().any(|s| s.id == id));
    let (replay, rx) = client.subscribe(&id, 0).expect("subscribe");
    assert!(!replay.is_empty());
    client.input(&id, "hello-auth\n").expect("input");
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut text = String::new();
    while Instant::now() < deadline && !text.contains("hello-auth") {
        if let Ok(record) = rx.recv_timeout(Duration::from_millis(100))
            && let Event::PtyChunk { data, .. } = &record.event
        {
            text.push_str(&String::from_utf8_lossy(data));
        }
    }
    assert!(text.contains("hello-auth"), "text={text:?}");
    client.kill(&id).expect("kill");
    drop(client);

    // 重启后旧 token 仍有效（持久化）
    let old_pairing = daemon.pairing.clone();
    drop(daemon);
    let daemon2 = Daemon::start(&dir, None);
    let mut client2 = DaemonClient::connect_tcp(daemon2.addr.clone()).expect("connect2");
    client2.authenticate(&token).expect("旧 token 应仍有效");
    client2.ping().expect("ping2");

    // 旧配对码已失效
    let mut client3 = DaemonClient::connect_tcp(daemon2.addr.clone()).expect("connect3");
    assert!(client3.pair(&old_pairing, "replay-device").is_err());

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn device_revocation_invalidates_token() {
    let dir = tmp("revoke");
    std::fs::create_dir_all(&dir).expect("dir");
    let daemon = Daemon::start(&dir, Some("admin-token"));
    let old_pairing = daemon.pairing.clone();

    let mut admin = DaemonClient::connect_tcp(daemon.addr.clone()).expect("connect admin");
    admin.authenticate("admin-token").expect("admin auth");

    // 配对一台设备
    let mut phone = DaemonClient::connect_tcp(daemon.addr.clone()).expect("connect phone");
    let phone_token = phone.pair(&old_pairing, "test-phone").expect("pair");
    phone.authenticate(&phone_token).expect("phone auth");
    phone.ping().expect("phone ping");

    let devices = admin.devices().expect("devices");
    assert_eq!(devices.len(), 2, "devices={devices:?}");
    let phone_id = devices
        .iter()
        .find(|d| d["name"] == "test-phone")
        .expect("phone device")["id"]
        .as_str()
        .expect("id")
        .to_string();
    assert_eq!(admin.revoke_device(&phone_id).expect("revoke"), 1);

    // 被吊销的 token 失效；管理员仍可用
    let mut phone2 = DaemonClient::connect_tcp(daemon.addr.clone()).expect("connect phone2");
    assert!(
        phone2.authenticate(&phone_token).is_err(),
        "吊销后 token 应失效"
    );
    admin.ping().expect("admin 仍可用");

    // 重启后吊销状态保持
    drop(admin);
    drop(phone);
    drop(daemon);
    let daemon2 = Daemon::start(&dir, None);
    let mut admin2 = DaemonClient::connect_tcp(daemon2.addr.clone()).expect("connect admin2");
    admin2
        .authenticate("admin-token")
        .expect("admin token 持久化");
    let mut phone3 = DaemonClient::connect_tcp(daemon2.addr.clone()).expect("connect phone3");
    assert!(phone3.authenticate(&phone_token).is_err());

    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn bootstrap_token_flag_authenticates() {
    let dir = tmp("bootstrap");
    std::fs::create_dir_all(&dir).expect("dir");
    let daemon = Daemon::start(&dir, Some("dev-bootstrap-token"));
    let mut client = DaemonClient::connect_tcp(daemon.addr.clone()).expect("connect");
    client
        .authenticate("dev-bootstrap-token")
        .expect("bootstrap token 应可用");
    client.ping().expect("ping");
    std::fs::remove_dir_all(&dir).ok();
}
