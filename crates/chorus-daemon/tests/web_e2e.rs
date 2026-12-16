//! Web 壳端到端：HTTP 静态页 + WebSocket 上的 NDJSON 控制面。

#![cfg(unix)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tungstenite::Message;
use tungstenite::stream::MaybeTlsStream;

type Ws = tungstenite::WebSocket<MaybeTlsStream<TcpStream>>;

struct Daemon {
    child: Child,
    http: String,
    ws: String,
}

impl Daemon {
    fn start(data_dir: &Path) -> Self {
        Self::start_with(data_dir, &[])
    }

    fn start_with(data_dir: &Path, extra: &[&str]) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_chorus-daemon"));
        command
            .arg("--http")
            .arg("127.0.0.1:0")
            .arg("--ws")
            .arg("127.0.0.1:0")
            .arg("--token")
            .arg("web-token")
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
        let stdout = child.stdout.take().expect("stdout");
        let mut reader = BufReader::new(stdout);
        let mut http = None;
        let mut ws = None;
        while http.is_none() || ws.is_none() {
            let mut line = String::new();
            if reader.read_line(&mut line).expect("read") == 0 {
                break;
            }
            let line = line.trim();
            if let Some(rest) = line.strip_prefix("READY http://") {
                http = Some(rest.trim_end_matches('/').to_string());
            } else if let Some(rest) = line.strip_prefix("READY ws://") {
                ws = Some(rest.to_string());
            }
        }
        Self {
            child,
            http: http.expect("http addr"),
            ws: ws.expect("ws addr"),
        }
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
        "/tmp/cweb-{}-{}-{name}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
            % 1_000_000
    ))
}

fn http_get(addr: &str, path: &str) -> String {
    let mut stream = TcpStream::connect(addr).expect("connect http");
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: chorus\r\nConnection: close\r\n\r\n"
    )
    .expect("send");
    // 服务端关闭时可能带 RST（未读字节），按 EOF 处理
    let mut response = String::new();
    let mut chunk = [0u8; 4096];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => response.push_str(&String::from_utf8_lossy(&chunk[..n])),
            Err(err) if err.kind() == std::io::ErrorKind::ConnectionReset => break,
            Err(err) => panic!("read response: {err}"),
        }
    }
    response
}

fn open_ws(addr: &str) -> (Ws, Value) {
    let (socket, _response) = tungstenite::connect(format!("ws://{addr}")).expect("ws connect");
    if let MaybeTlsStream::Plain(stream) = socket.get_ref() {
        stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
    }
    (socket, Value::Null)
}

/// 从 websocket 读一条消息，**总等待不超过 5 秒**。
///
/// 注意：`set_read_timeout(5s)` 只会让单次 read 在无数据时返回 `WouldBlock`，
/// 原先这里是 `continue` 死循环 —— 服务器不回应时测试会**永久挂住**
/// （v0.9.139 的发布前校验因此被 20 分钟 job 超时取消）。
fn read_message(socket: &mut Ws) -> Message {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if Instant::now() >= deadline {
            panic!("ws read: 5 秒内没有收到消息");
        }
        match socket.read() {
            Ok(msg) => return msg,
            Err(tungstenite::Error::Io(err)) if err.kind() == std::io::ErrorKind::WouldBlock => {
                continue;
            }
            Err(err) => panic!("ws read: {err:?}"),
        }
    }
}

fn send_json(socket: &mut Ws, value: Value) {
    socket
        .send(Message::Text(value.to_string().into()))
        .expect("ws send");
}

fn recv_json(socket: &mut Ws) -> Value {
    // 同上：单次 WouldBlock 不能无限重试（否则 5 秒读超时形同虚设）。
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if Instant::now() >= deadline {
            panic!("ws read: 10 秒内没有收到 JSON 响应");
        }
        let msg = match socket.read() {
            Ok(msg) => msg,
            Err(tungstenite::Error::Io(err)) if err.kind() == std::io::ErrorKind::WouldBlock => {
                continue;
            }
            Err(err) => panic!("ws read: {err:?}"),
        };
        match msg {
            Message::Text(text) => return serde_json::from_str(&text).expect("json"),
            Message::Binary(bytes) => {
                return serde_json::from_slice(&bytes).expect("json");
            }
            Message::Close(_) => panic!("ws closed"),
            _ => continue,
        }
    }
}

fn http_post_sync(addr: &str, pubkey: &str, body: &[u8]) -> String {
    let mut stream = TcpStream::connect(addr).expect("connect http");
    write!(
        stream,
        "POST /sync/{pubkey} HTTP/1.1\r\nHost: chorus\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .expect("send headers");
    stream.write_all(body).expect("send body");
    let mut response = String::new();
    stream.read_to_string(&mut response).expect("read response");
    response
}
#[test]
fn serves_page_and_ws_control_plane() {
    let dir = tmp("run");
    std::fs::create_dir_all(&dir).expect("dir");
    let daemon = Daemon::start(&dir);

    // 1) 静态页面
    let page = http_get(&daemon.http, "/");
    assert!(page.starts_with("HTTP/1.1 200 OK"), "page={page:.120}");
    assert!(page.contains("Chorus"), "页面应含标题");
    assert!(page.contains("WebSocket"), "页面应含 WS 逻辑");
    assert!(page.contains(&daemon.ws), "页面应注入 WS 地址");
    assert!(!page.contains("__WS_URL__"), "占位符应被替换");

    // 2) 未认证：命令被拒
    let (mut anon, _) = open_ws(&daemon.ws);
    send_json(&mut anon, json!({"cmd":"ping"}));
    let reply = recv_json(&mut anon);
    assert_eq!(reply["error"], "unauthorized", "reply={reply}");

    // 3) 认证 → 创建 → 订阅 → 输入
    let (mut socket, _) = open_ws(&daemon.ws);
    send_json(&mut socket, json!({"cmd":"hello","token":"web-token"}));
    assert_eq!(recv_json(&mut socket)["authenticated"], true);

    // info：版本/协议/计数
    send_json(&mut socket, json!({"cmd":"info"}));
    let info = recv_json(&mut socket);
    assert_eq!(info["ok"], true);
    assert!(info["version"].as_str().is_some_and(|v| !v.is_empty()));
    assert!(info["proto"].as_u64().is_some_and(|v| v >= 1));
    assert!(info["session_count"].is_u64());

    send_json(&mut socket, json!({"cmd":"list"}));
    assert!(recv_json(&mut socket)["sessions"].is_array());

    send_json(
        &mut socket,
        json!({"cmd":"create","program":"sh","args":["-c","printf 'ready\\n'; read l; printf 'got:%s\\n' \"$l\""],"agent":"web-agent","workspace":"/tmp"}),
    );
    let created = recv_json(&mut socket);
    let session = created["session"].as_str().expect("session").to_string();

    // 订阅走独立 WS（与 TCP 设计一致）
    let (mut stream_conn, _) = open_ws(&daemon.ws);
    send_json(&mut stream_conn, json!({"cmd":"hello","token":"web-token"}));
    assert_eq!(recv_json(&mut stream_conn)["authenticated"], true);
    send_json(
        &mut stream_conn,
        json!({"cmd":"subscribe","session":session,"from":0}),
    );
    let sub = recv_json(&mut stream_conn);
    assert!(sub["replay"].is_array());

    send_json(
        &mut socket,
        json!({"cmd":"input","session":session,"data":"hello-web\n"}),
    );
    assert_eq!(recv_json(&mut socket)["ok"], true);
    let mut got = String::new();
    for _ in 0..20 {
        let frame = recv_json(&mut stream_conn);
        if let Some(record) = frame.get("record")
            && let Some(chunk) = record.pointer("/event/PtyChunk/data")
            && let Some(bytes) = chunk.as_array()
        {
            got.extend(
                bytes
                    .iter()
                    .filter_map(|v| v.as_u64())
                    .map(|v| v as u8 as char),
            );
        }
        if got.contains("hello-web") {
            break;
        }
    }
    assert!(got.contains("hello-web"), "got={got:?}");

    // 设备公钥 + 保险库读写（Web 端配对/凭据面板依赖）
    send_json(&mut socket, json!({"cmd":"device-pubkey"}));
    let pubkey = recv_json(&mut socket);
    assert_eq!(pubkey["ok"], true);
    assert!(
        pubkey["pubkey"].as_str().is_some_and(|k| k.len() == 64),
        "pubkey={pubkey}"
    );
    send_json(&mut socket, json!({"cmd":"vault-list"}));
    assert_eq!(
        recv_json(&mut socket)["names"].as_array().map(|a| a.len()),
        Some(0)
    );
    send_json(
        &mut socket,
        json!({"cmd":"vault-set","name":"web.key","value":"web-secret"}),
    );
    assert_eq!(recv_json(&mut socket)["ok"], true);
    send_json(&mut socket, json!({"cmd":"vault-get","name":"web.key"}));
    assert_eq!(recv_json(&mut socket)["value"], "web-secret");
    send_json(&mut socket, json!({"cmd":"vault-list"}));
    let names = recv_json(&mut socket);
    assert_eq!(names["names"], json!(["web.key"]));

    // 插件列表（本测试未放置插件，应为空数组且命令成功）
    send_json(&mut socket, json!({"cmd":"plugins"}));
    let plugins = recv_json(&mut socket);
    assert_eq!(plugins["ok"], true);
    assert!(plugins["plugins"].is_array());

    // 快照：元信息 + 最近输出
    send_json(
        &mut socket,
        json!({"cmd":"snapshot","session":session,"tail_bytes":1024}),
    );
    let snap = recv_json(&mut socket);
    assert_eq!(snap["ok"], true);
    assert_eq!(snap["snapshot"]["id"], session);
    assert!(snap["snapshot"]["tail"].as_str().is_some());
    assert!(snap["snapshot"]["last_seq"].as_u64().unwrap_or(0) > 0);

    // 多会话：再建一个，list 应有 2 个
    send_json(
        &mut socket,
        json!({"cmd":"create","program":"cat","agent":"second","workspace":"/tmp"}),
    );
    let created2 = recv_json(&mut socket);
    assert!(created2["session"].as_str().is_some());
    send_json(&mut socket, json!({"cmd":"list"}));
    let list = recv_json(&mut socket);
    assert_eq!(
        list["sessions"].as_array().map(|a| a.len()),
        Some(2),
        "list={list}"
    );

    // 断线重连：新订阅连接从 0 回放应包含刚才的输出
    drop(stream_conn);
    let (mut reconnect, _) = open_ws(&daemon.ws);
    send_json(&mut reconnect, json!({"cmd":"hello","token":"web-token"}));
    assert_eq!(recv_json(&mut reconnect)["authenticated"], true);
    send_json(
        &mut reconnect,
        json!({"cmd":"subscribe","session":session,"from":0}),
    );
    let sub2 = recv_json(&mut reconnect);
    let replay_text = sub2["replay"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|r| r.pointer("/event/PtyChunk/data"))
                .filter_map(|data| data.as_array())
                .flat_map(|bytes| bytes.iter().filter_map(|v| v.as_u64()))
                .map(|v| v as u8 as char)
                .collect::<String>()
        })
        .unwrap_or_default();
    assert!(
        replay_text.contains("hello-web"),
        "重连回放应包含历史输出: {replay_text:?}"
    );
    // 快照续订语义：从 last_seq+1 订阅不应重复回放旧事件
    //
    // 必须另开一条连接：`subscribe` 的 Outcome::Stream 会让 handle_ws 进入
    // 「一直转发该订阅的事件」的循环（`for record in events` + return），
    // 不再读这条连接上的后续命令。原先在 **同一条 reconnect 连接**上发第二个
    // subscribe 是撞运气（事件流恰好没到才偶然有响应），v0.9.147 的 CI 上
    // 10 秒 deadline 把它暴露为 `ws read: 10 秒内没有收到 JSON 响应`。
    let snap_last = snap["snapshot"]["last_seq"].as_u64().unwrap_or(0);
    let (mut resumed_conn, _) = open_ws(&daemon.ws);
    send_json(
        &mut resumed_conn,
        json!({"cmd":"hello","token":"web-token"}),
    );
    assert_eq!(recv_json(&mut resumed_conn)["authenticated"], true);
    send_json(
        &mut resumed_conn,
        json!({"cmd":"subscribe","session":session,"from":snap_last + 1}),
    );
    let resumed = recv_json(&mut resumed_conn);
    // 断言「**没有旧事件**」，而不是「回放为空」。
    // 快照之后会话还可能产生新事件（v0.9.148 实测：shell 退出多了 SessionExited seq 6），
    // 从 snap_last+1 订阅当然会回放它们 —— 那不是重复，是正确的续订。
    // 原断言要求 replay 为空，CI 上撞上退出事件就红。
    let stale: Vec<u64> = resumed["replay"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|r| r.get("seq").and_then(|v| v.as_u64()))
                .filter(|seq| *seq <= snap_last)
                .collect()
        })
        .unwrap_or_default();
    assert!(
        stale.is_empty(),
        "从 last_seq+1 续订不应回放旧事件（<= {snap_last}）: {resumed}"
    );

    drop(daemon);
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn ws_binary_frames_stream_events() {
    let dir = tmp("frames");
    std::fs::create_dir_all(&dir).expect("dir");
    let daemon = Daemon::start(&dir);
    let (mut ws, _) = open_ws(&daemon.ws);

    // hello 里声明 frames=true：后续事件流走二进制 v1 帧
    send_json(
        &mut ws,
        json!({"cmd":"hello","token":"web-token","frames":true}),
    );
    assert_eq!(recv_json(&mut ws)["authenticated"], true);

    send_json(
        &mut ws,
        json!({"cmd":"create","program":"sh","args":["-c","while true; do printf 'frames-marker\\n'; sleep 0.2; done"],"agent":"t","workspace":"/tmp"}),
    );
    let id = recv_json(&mut ws)["session"]
        .as_str()
        .expect("session")
        .to_string();
    send_json(&mut ws, json!({"cmd":"subscribe","session":id,"from":0}));
    let _reply = recv_json(&mut ws);

    let mut found = false;
    for _ in 0..200 {
        let msg = read_message(&mut ws);
        if let Message::Binary(bytes) = msg {
            let (record, _) = chorus_proto::decode_record(&bytes).expect("decode frame");
            if let chorus_proto::Event::PtyChunk { data, .. } = &record.event
                && String::from_utf8_lossy(data).contains("frames-marker")
            {
                found = true;
                break;
            }
        }
    }
    assert!(found, "应在二进制帧中收到 frames-marker");
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn http_sync_endpoint_imports_sealed_bundle() {
    let dir = tmp("httpsync");
    std::fs::create_dir_all(&dir).expect("dir");
    let daemon = Daemon::start(&dir);

    // 通过 WS 拿到 daemon 设备公钥
    let (mut ws, _) = open_ws(&daemon.ws);
    send_json(&mut ws, json!({"cmd":"hello","token":"web-token"}));
    assert_eq!(recv_json(&mut ws)["authenticated"], true);
    send_json(&mut ws, json!({"cmd":"device-pubkey"}));
    let pubkey = recv_json(&mut ws)["pubkey"]
        .as_str()
        .expect("pubkey")
        .to_string();
    drop(ws);

    // 对端设备把凭据封给 daemon 公钥，POST 到 /sync/<pubkey>
    let peer_dir = tmp("httpsync-peer");
    let peer = chorus_secrets::DeviceIdentity::load_or_create(&peer_dir).expect("peer");
    assert!(!peer.public_key_hex().is_empty());
    let mut entries = std::collections::BTreeMap::new();
    entries.insert("http.key".to_string(), "sk-http".to_string());
    let payload = serde_json::to_vec(&entries).expect("payload");
    let sealed = chorus_secrets::seal_to(&pubkey, &payload).expect("seal");
    let body = sealed.as_bytes();
    let mut stream = TcpStream::connect(daemon.http.split('/').next().unwrap_or(&daemon.http))
        .expect("connect http");
    write!(
        stream,
        "POST /sync/{pubkey} HTTP/1.1\r\nHost: chorus\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .expect("send headers");
    stream.write_all(body).expect("send body");
    let mut response = String::new();
    stream.read_to_string(&mut response).expect("read response");
    assert!(response.contains("\"ok\":true"), "response={response}");

    // 凭据已导入
    let (mut ws, _) = open_ws(&daemon.ws);
    send_json(&mut ws, json!({"cmd":"hello","token":"web-token"}));
    recv_json(&mut ws);
    send_json(&mut ws, json!({"cmd":"vault-get","name":"http.key"}));
    assert_eq!(recv_json(&mut ws)["value"], "sk-http");
    std::fs::remove_dir_all(dir).ok();
    std::fs::remove_dir_all(peer_dir).ok();
}

#[test]
fn http_sync_rejects_forged_and_replayed_bundles() {
    let dir = tmp("syncsig");
    std::fs::create_dir_all(&dir).expect("dir");
    let daemon = Daemon::start(&dir);
    let http = daemon.http.trim_end_matches('/').to_string();

    // A 的设备公钥
    let (mut ws, _) = open_ws(&daemon.ws);
    send_json(&mut ws, json!({"cmd":"hello","token":"web-token"}));
    assert_eq!(recv_json(&mut ws)["authenticated"], true);
    send_json(&mut ws, json!({"cmd":"device-pubkey"}));
    let daemon_pub = recv_json(&mut ws)["pubkey"]
        .as_str()
        .expect("pubkey")
        .to_string();
    drop(ws);

    // 对端身份 T：完成配对（A 记录 T 的验签公钥）
    let peer = chorus_secrets::DeviceIdentity::load_or_create(tmp("syncsig-peer")).expect("peer");
    let peer_pub = peer.public_key_hex();
    let (mut ws, _) = open_ws(&daemon.ws);
    send_json(&mut ws, json!({"cmd":"hello","token":"web-token"}));
    recv_json(&mut ws);
    send_json(&mut ws, json!({"cmd":"pair-initiate","peer":peer_pub}));
    let id = recv_json(&mut ws)["id"].as_str().expect("id").to_string();
    send_json(&mut ws, json!({"cmd":"pair-confirm","id":id}));
    let sealed_for_peer = recv_json(&mut ws)["sealed"]
        .as_str()
        .expect("sealed")
        .to_string();
    drop(ws);

    // T 解开 A 的配对包，回封自己的 sig_pubkey + 空 entries
    let plain = peer
        .open_sealed(&sealed_for_peer)
        .expect("open pair bundle");
    let pair_bundle = serde_json::from_slice::<Value>(&plain).expect("pair json");
    assert!(pair_bundle["sig_pubkey"].as_str().is_some());
    let reply = serde_json::json!({
        "v": 1,
        "sender": peer_pub,
        "sig_pubkey": peer.signing_key_hex(),
        "entries": {},
    });
    let sealed_back =
        chorus_secrets::seal_to(&daemon_pub, &serde_json::to_vec(&reply).expect("json"))
            .expect("seal back");
    let (mut ws, _) = open_ws(&daemon.ws);
    send_json(&mut ws, json!({"cmd":"hello","token":"web-token"}));
    recv_json(&mut ws);
    send_json(
        &mut ws,
        json!({"cmd":"pair-complete","id":id,"sealed":sealed_back}),
    );
    assert_eq!(recv_json(&mut ws)["ok"], true);
    drop(ws);

    // 伪造签名：另一把 Ed25519 私钥签名
    let forger =
        chorus_secrets::DeviceIdentity::load_or_create(tmp("syncsig-forger")).expect("forger");
    let mut payload = serde_json::json!({
        "v": 1,
        "sender": peer_pub,
        "sig_pubkey": peer.signing_key_hex(),
        "seq": 1u64,
        "ts_ms": 1u64,
        "entries": {"forged.key": "nope"},
    });
    let wrong_sig = forger.sign(&serde_json::to_vec(&payload).expect("json"));
    payload["sig"] = json!(wrong_sig);
    let sealed_forged =
        chorus_secrets::seal_to(&daemon_pub, &serde_json::to_vec(&payload).expect("json"))
            .expect("seal forged");
    let response = http_post_sync(&http, &peer_pub, sealed_forged.as_bytes());
    assert!(
        response.contains("\"ok\":false"),
        "伪造签名应被拒: {response}"
    );

    // 正确签名：第一次接受，第二次重放被拒
    let mut payload = serde_json::json!({
        "v": 1,
        "sender": peer_pub,
        "sig_pubkey": peer.signing_key_hex(),
        "seq": 1u64,
        "ts_ms": 1u64,
        "entries": {"signed.key": "ok"},
    });
    let sign = peer.sign(&serde_json::to_vec(&payload).expect("json"));
    payload["sig"] = json!(sign);
    let sealed_ok =
        chorus_secrets::seal_to(&daemon_pub, &serde_json::to_vec(&payload).expect("json"))
            .expect("seal ok");
    let first = http_post_sync(&http, &peer_pub, sealed_ok.as_bytes());
    assert!(first.contains("\"ok\":true"), "正确签名应接受: {first}");
    let replay = http_post_sync(&http, &peer_pub, sealed_ok.as_bytes());
    assert!(replay.contains("\"ok\":false"), "重放应被拒: {replay}");
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn static_dir_serves_files_and_blocks_traversal() {
    let dir = tmp("static");
    std::fs::create_dir_all(&dir).expect("dir");
    let www = dir.join("www");
    std::fs::create_dir_all(&www).expect("www");
    std::fs::write(www.join("hello.html"), "<h1>chorus static</h1>").expect("write");
    let www_arg = www.to_string_lossy().into_owned();
    let daemon = Daemon::start_with(&dir, &["--static-dir", &www_arg]);

    let page = http_get(&daemon.http, "/static/hello.html");
    assert!(page.contains("<h1>chorus static</h1>"), "page={page}");
    assert!(page.contains("Content-Type: text/html"), "page={page}");

    let missing = http_get(&daemon.http, "/static/nope.txt");
    assert!(missing.contains("404"), "missing={missing}");
    let traversal = http_get(&daemon.http, "/static/../Cargo.toml");
    assert!(traversal.contains("404"), "traversal={traversal}");
    std::fs::remove_dir_all(dir).ok();
}
