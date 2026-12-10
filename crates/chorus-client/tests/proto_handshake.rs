//! 协议版本协商：客户端从回复中学习 daemon 版本，并能在主版本不一致时告警。
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;

use chorus_client::DaemonClient;

fn spawn_stub_daemon(proto: u16, version: &str) -> (String, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr").to_string();
    let version = version.to_string();
    let handle = std::thread::spawn(move || {
        if let Ok((stream, _)) = listener.accept() {
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let mut line = String::new();
            let _ = reader.read_line(&mut line);
            let mut writer = stream;
            let reply = serde_json::json!({
                "ok": true,
                "version": version,
                "proto": proto,
            });
            let _ = writeln!(writer, "{reply}");
            let _ = writer.flush();
        }
    });
    (addr, handle)
}

#[test]
fn learns_remote_proto_and_version() {
    let (addr, handle) = spawn_stub_daemon(1, "0.1.0");
    let mut client = DaemonClient::connect_tcp(addr).expect("connect");
    let reply = client
        .call(serde_json::json!({"cmd":"info"}))
        .expect("call");
    assert_eq!(reply["proto"], 1);
    assert_eq!(client.remote_proto(), Some(1));
    assert_eq!(client.remote_version(), Some("0.1.0"));
    assert!(!client.protocol_mismatch(), "同版本不应告警");
    let _ = handle.join();
}

#[test]
fn detects_protocol_mismatch() {
    let (addr, handle) = spawn_stub_daemon(99, "9.9.9");
    let mut client = DaemonClient::connect_tcp(addr).expect("connect");
    let _ = client
        .call(serde_json::json!({"cmd":"info"}))
        .expect("call");
    assert_eq!(client.remote_proto(), Some(99));
    assert!(client.protocol_mismatch(), "主版本不一致应告警");
    let _ = handle.join();
}
