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
        Self::start_with(socket, data_dir, &[])
    }

    fn start_with(socket: &Path, data_dir: &Path, extra: &[&str]) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_chorus-daemon"));
        command
            .arg("--socket")
            .arg(socket)
            .arg("--data-dir")
            .arg(data_dir)
            .env("CHORUS_SYNC_INTERVAL_MS", "300")
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        for arg in extra {
            command.arg(arg);
        }
        let mut child = command.spawn().expect("spawn daemon");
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

#[test]
fn pairing_workflow_requires_confirmation_and_exchanges_credentials() {
    let dir_a = tmp("pair-a");
    let dir_b = tmp("pair-b");
    std::fs::create_dir_all(&dir_a).expect("dir a");
    std::fs::create_dir_all(&dir_b).expect("dir b");

    let daemon_a = Daemon::start(&dir_a.join("d.sock"), &dir_a.join("data"));
    let daemon_b = Daemon::start(&dir_b.join("d.sock"), &dir_b.join("data"));
    let mut a = DaemonClient::connect_unix(dir_a.join("d.sock")).expect("connect a");
    let mut b = DaemonClient::connect_unix(dir_b.join("d.sock")).expect("connect b");

    let pub_a = a.device_pubkey().expect("pub a");
    let pub_b = b.device_pubkey().expect("pub b");
    a.vault_set("a.key", "from-a").expect("set a");
    b.vault_set("b.key", "from-b").expect("set b");

    let (id_a, code_a) = a.pair_initiate(&pub_b).expect("init a");
    let (id_b, code_b) = b.pair_initiate(&pub_a).expect("init b");
    assert_eq!(code_a, code_b, "两端 SAS 应一致");

    // 未确认不能完成
    assert!(a.pair_complete(&id_a, "00").is_err());

    let sealed_for_b = a.pair_confirm(&id_a).expect("confirm a");
    let sealed_for_a = b.pair_confirm(&id_b).expect("confirm b");
    assert!(!sealed_for_b.contains("from-a"), "密文不应含明文");

    assert_eq!(
        a.pair_complete(&id_a, &sealed_for_a).expect("complete a"),
        1
    );
    assert_eq!(
        b.pair_complete(&id_b, &sealed_for_b).expect("complete b"),
        1
    );
    assert_eq!(
        a.vault_get("b.key").expect("a gets b"),
        Some("from-b".into())
    );
    assert_eq!(
        b.vault_get("a.key").expect("b gets a"),
        Some("from-a".into())
    );

    // 完成后配对不可重复使用
    assert!(a.pair_complete(&id_a, &sealed_for_a).is_err());

    drop(a);
    drop(b);
    drop(daemon_a);
    drop(daemon_b);
    std::fs::remove_dir_all(dir_a).ok();
    std::fs::remove_dir_all(dir_b).ok();
}

#[test]
fn shared_dir_sync_and_rotation_via_daemons() {
    let dir_a = tmp("sync-a");
    let dir_b = tmp("sync-b");
    let sync_dir = tmp("sync-shared");
    std::fs::create_dir_all(&dir_a).expect("a");
    std::fs::create_dir_all(&dir_b).expect("b");
    std::fs::create_dir_all(&sync_dir).expect("shared");
    let sync = sync_dir.to_string_lossy().into_owned();

    let daemon_a = Daemon::start_with(
        &dir_a.join("d.sock"),
        &dir_a.join("data"),
        &["--sync-dir", &sync],
    );
    let daemon_b = Daemon::start_with(
        &dir_b.join("d.sock"),
        &dir_b.join("data"),
        &["--sync-dir", &sync],
    );
    let mut a = DaemonClient::connect_unix(dir_a.join("d.sock")).expect("connect a");
    let mut b = DaemonClient::connect_unix(dir_b.join("d.sock")).expect("connect b");
    let pub_a = a.device_pubkey().expect("pub a");
    let pub_b = b.device_pubkey().expect("pub b");

    a.vault_set("seed.a", "from-a").expect("set a");
    let (id_a, code_a) = a.pair_initiate(&pub_b).expect("init a");
    let (id_b, code_b) = b.pair_initiate(&pub_a).expect("init b");
    assert_eq!(code_a, code_b);
    let sealed_for_b = a.pair_confirm(&id_a).expect("confirm a");
    let sealed_for_a = b.pair_confirm(&id_b).expect("confirm b");
    a.pair_complete(&id_a, &sealed_for_a).expect("complete a");
    b.pair_complete(&id_b, &sealed_for_b).expect("complete b");
    assert!(a.peers().expect("peers a").contains(&pub_b));

    b.vault_set("seed.b", "from-b").expect("set b");
    let mut synced = false;
    for _ in 0..40 {
        let a_has = a.vault_get("seed.b").expect("a get") == Some("from-b".to_string());
        let b_has = b.vault_get("seed.a").expect("b get") == Some("from-a".to_string());
        if a_has && b_has {
            synced = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    assert!(synced, "共享目录自动同步未生效");

    let version_before = a.vault_status().expect("status")["version"]
        .as_u64()
        .expect("version");
    let version_after = a.vault_rotate().expect("rotate");
    assert!(version_after > version_before);
    assert_eq!(
        a.vault_get("seed.a").expect("still readable"),
        Some("from-a".to_string())
    );

    drop(a);
    drop(b);
    drop(daemon_a);
    drop(daemon_b);
    std::fs::remove_dir_all(dir_a).ok();
    std::fs::remove_dir_all(dir_b).ok();
    std::fs::remove_dir_all(sync_dir).ok();
}
