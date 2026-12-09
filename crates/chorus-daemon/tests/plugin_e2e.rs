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
