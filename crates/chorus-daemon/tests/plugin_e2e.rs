//! daemon 插件装配端到端：目录加载、列表、执行、能力拒绝不致命。

#![cfg(unix)]

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use chorus_client::DaemonClient;

struct Daemon {
    child: Child,
}

impl Daemon {
    fn start_with_args(socket: &Path, data_dir: &Path, extra: &[&str]) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_chorus-daemon"));
        command
            .arg("--socket")
            .arg(socket)
            .arg("--data-dir")
            .arg(data_dir);
        for arg in extra {
            command.arg(arg);
        }
        let mut child = command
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

impl Daemon {
    fn start(socket: &Path, data_dir: &Path) -> Self {
        Self::start_with_args(socket, data_dir, &[])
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
        "/tmp/cplug-{}-{}-{name}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
            % 1_000_000
    ))
}

const NET_WAT: &str = r#"
(module
  (import "chorus:net" "fetch" (func $fetch (param i32) (result i32)))
  (func (export "run") (result i32) (call $fetch (i32.const 0))))
"#;

const PROC_WAT: &str = r#"
(module
  (import "chorus:proc" "spawn" (func $spawn (param i32) (result i32)))
  (func (export "run") (result i32) (call $spawn (i32.const 0))))
"#;

fn write_plugin(root: &Path, dir: &str, manifest: &str, wasm: &str) {
    let path = root.join(dir);
    std::fs::create_dir_all(&path).expect("plugin dir");
    std::fs::write(path.join("manifest.json"), manifest).expect("manifest");
    std::fs::write(path.join("plugin.wasm"), wasm).expect("wasm");
}

#[test]
fn daemon_loads_plugins_and_denies_undeclared_capabilities() {
    let dir = tmp("run");
    std::fs::create_dir_all(&dir).expect("dir");
    let plugins_dir = dir.join("data").join("plugins");

    write_plugin(
        &plugins_dir,
        "acme.net",
        r#"{"id":"acme.net","name":"Acme Net","version":"0.1.0","kind":"wasm",
            "capabilities":[{"type":"net","hosts":["api.acme.dev"]}]}"#,
        NET_WAT,
    );
    write_plugin(
        &plugins_dir,
        "acme.proc",
        r#"{"id":"acme.proc","name":"Acme Proc","version":"0.1.0","kind":"wasm",
            "capabilities":[{"type":"net","hosts":["api.acme.dev"]}]}"#,
        PROC_WAT,
    );
    write_plugin(&plugins_dir, "broken", "{ this is not json", NET_WAT);

    let socket = dir.join("d.sock");
    let _daemon = Daemon::start(&socket, &dir.join("data"));
    let mut client = DaemonClient::connect_unix(&socket).expect("connect");

    let plugins = client.plugins().expect("plugins");
    assert_eq!(plugins.len(), 3, "plugins={plugins:?}");
    let net = plugins
        .iter()
        .find(|p| p["id"] == "acme.net")
        .expect("acme.net");
    assert_eq!(net["status"], "ready");
    assert_eq!(net["kind"], "wasm");
    let broken = plugins
        .iter()
        .find(|p| p["dir"] == "broken")
        .expect("broken");
    assert_eq!(broken["status"], "error");

    // 审计：三条加载记录
    let entries = client.audit(10).expect("audit");
    assert_eq!(entries.len(), 3, "entries={entries:?}");
    assert!(
        entries
            .iter()
            .any(|e| e["id"] == "acme.net" && e["status"] == "ready")
    );

    // 声明了 net：可用，host 函数返回 200
    assert_eq!(client.plugin_run("acme.net").expect("run net"), 200);

    // 未声明 proc-spawn：拒绝，但 daemon 不受影响
    let err = client.plugin_run("acme.proc").expect_err("denied");
    assert!(err.to_string().contains("capability denied"), "err={err}");
    client.ping().expect("daemon 仍健康");

    // 不存在的插件
    assert!(client.plugin_run("nope").is_err());

    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn rejects_unsigned_plugins_when_pubkey_configured() {
    use chorus_plugin_host::signature::{public_key_hex, sign_wasm, signing_key_from_seed};

    let dir = tmp("signature");
    std::fs::create_dir_all(&dir).expect("dir");
    let plugins_dir = dir.join("data").join("plugins");
    let key = signing_key_from_seed(&[42u8; 32]);
    let pubkey = public_key_hex(&key);

    // 合法签名
    let signed_wasm = NET_WAT;
    write_plugin(
        &plugins_dir,
        "signed.net",
        &format!(
            r#"{{"id":"signed.net","name":"Signed Net","version":"0.1.0","kind":"wasm",
                "capabilities":[{{"type":"net","hosts":["api.acme.dev"]}}],
                "signature":"{}"}}"#,
            sign_wasm(&key, signed_wasm.as_bytes())
        ),
        signed_wasm,
    );
    // 缺失签名
    write_plugin(
        &plugins_dir,
        "unsigned.net",
        r#"{"id":"unsigned.net","name":"Unsigned","version":"0.1.0","kind":"wasm",
            "capabilities":[{"type":"net","hosts":["api.acme.dev"]}]}"#,
        NET_WAT,
    );
    // 签名与内容不符
    write_plugin(
        &plugins_dir,
        "tampered.net",
        &format!(
            r#"{{"id":"tampered.net","name":"Tampered","version":"0.1.0","kind":"wasm",
                "capabilities":[{{"type":"net","hosts":["api.acme.dev"]}}],
                "signature":"{}"}}"#,
            sign_wasm(&key, b"different bytes")
        ),
        NET_WAT,
    );

    let socket = dir.join("d.sock");
    let _daemon =
        Daemon::start_with_args(&socket, &dir.join("data"), &["--plugin-pubkey", &pubkey]);
    let mut client = DaemonClient::connect_unix(&socket).expect("connect");
    let plugins = client.plugins().expect("plugins");
    let status = |id: &str| {
        plugins
            .iter()
            .find(|p| p["id"] == id)
            .map(|p| p["status"].as_str().unwrap_or("").to_string())
            .unwrap_or_default()
    };
    assert_eq!(status("signed.net"), "ready", "plugins={plugins:?}");
    assert_eq!(status("unsigned.net"), "error");
    assert_eq!(status("tampered.net"), "error");
    assert_eq!(client.plugin_run("signed.net").expect("run signed"), 200);
    // 审计标记签名已启用
    let entries = client.audit(10).expect("audit");
    assert!(
        entries
            .iter()
            .any(|e| e["id"] == "signed.net" && e["signature_verified"] == true)
    );
    assert!(
        entries
            .iter()
            .any(|e| e["id"] == "unsigned.net" && e["status"] == "error")
    );

    std::fs::remove_dir_all(dir).ok();
}
