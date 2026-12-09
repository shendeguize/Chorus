//! daemon 凭据服务端到端：vault 读写、跨 daemon 加密导入、配对短码一致性。

#![cfg(unix)]

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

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
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn tmp(name: &str) -> PathBuf {
    PathBuf::from(format!(
        "/tmp/cvault-{}-{}-{name}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
            % 1_000_000
    ))
}

#[test]
fn daemon_vault_roundtrip_and_cross_device_import() {
    let dir_a = tmp("a");
    let dir_b = tmp("b");
    std::fs::create_dir_all(&dir_a).expect("dir a");
    std::fs::create_dir_all(&dir_b).expect("dir b");

    let daemon_a = Daemon::start(&dir_a.join("d.sock"), &dir_a.join("data"));
    let mut client_a = DaemonClient::connect_unix(dir_a.join("d.sock")).expect("connect a");
    let pub_a = client_a.device_pubkey().expect("pub a");

    client_a
        .vault_set("openai.key", "sk-daemon-secret")
        .expect("set");
    assert_eq!(
        client_a.vault_get("openai.key").expect("get"),
        Some("sk-daemon-secret".to_string())
    );
    assert_eq!(client_a.vault_list().expect("list"), vec!["openai.key"]);

    // 第二个 daemon：独立设备身份与保险库
    let daemon_b = Daemon::start(&dir_b.join("d.sock"), &dir_b.join("data"));
    let mut client_b = DaemonClient::connect_unix(dir_b.join("d.sock")).expect("connect b");
    let pub_b = client_b.device_pubkey().expect("pub b");
    assert_ne!(pub_a, pub_b);

    let sealed = client_a.vault_export(&pub_b).expect("export");
    assert!(!sealed.contains("sk-daemon-secret"), "密文不应含明文");
    assert_eq!(client_b.vault_import(&sealed).expect("import"), 1);
    assert_eq!(
        client_b.vault_get("openai.key").expect("get b"),
        Some("sk-daemon-secret".to_string())
    );

    // 配对短码：两端计算一致
    let code_a = client_a.pairing_code(&pub_b).expect("code a");
    let code_b = client_b.pairing_code(&pub_a).expect("code b");
    assert_eq!(code_a, code_b);
    assert_eq!(code_a.len(), 6);

    drop(client_a);
    drop(client_b);
    drop(daemon_a);
    drop(daemon_b);
    std::fs::remove_dir_all(dir_a).ok();
    std::fs::remove_dir_all(dir_b).ok();
}
