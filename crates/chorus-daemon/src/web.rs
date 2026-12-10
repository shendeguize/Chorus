//! Web 壳：静态页面 + WebSocket ↔ NDJSON 桥。
//!
//! 浏览器打开 `http://<http-addr>/`，页面通过 `ws://<ws-addr>` 发送与 TCP 相同的 NDJSON 命令。
//! 鉴权复用配对 token：WS 连接必须 `hello`/`pair`（`require_auth=true`）。

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;

use chorus_core::SessionManager;

use crate::auth::Auth;
use crate::plugins::PluginManager;
use crate::secrets::Secrets;

/// 处理一个 HTTP 连接：`/` 返回页面，`POST /sync/<pubkey>` 接收加密快照，其余 404。
pub fn handle_http(
    mut stream: TcpStream,
    ws_url: String,
    secrets: Arc<Secrets>,
    static_dir: Arc<Option<std::path::PathBuf>>,
) {
    // 读满 HTTP 请求头（可能分片到达），避免带着未读字节关闭连接导致 RST
    let mut request = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                request.extend_from_slice(&chunk[..n]);
                if request.windows(4).any(|w| w == b"\r\n\r\n") || request.len() > 16 * 1024 {
                    break;
                }
            }
            Err(_) => return,
        }
    }
    let header_end = request
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|index| index + 4);
    let header =
        String::from_utf8_lossy(&request[..header_end.unwrap_or(request.len())]).into_owned();
    let mut lines = header.lines();
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("GET");
    let path = parts.next().unwrap_or("/");
    let content_length: usize = lines
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            if name.eq_ignore_ascii_case("content-length") {
                value.trim().parse().ok()
            } else {
                None
            }
        })
        .unwrap_or(0);
    let mut body = request[header_end.unwrap_or(request.len())..].to_vec();
    if content_length > 8 * 1024 * 1024 {
        let _ = stream.write_all(
            b"HTTP/1.1 413 Payload Too Large\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        );
        let _ = stream.flush();
        return;
    }
    while body.len() < content_length {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => body.extend_from_slice(&chunk[..n]),
            Err(_) => break,
        }
    }
    body.truncate(content_length);

    if method == "POST" && path.starts_with("/sync/") {
        let sealed = String::from_utf8_lossy(&body).trim().to_string();
        let reply = match secrets.handle_incoming_sync(&sealed) {
            Ok(imported) => format!("{{\"ok\":true,\"imported\":{imported}}}"),
            Err(err) => format!(
                "{{\"ok\":false,\"error\":{}}}",
                serde_json::json!(err.to_string())
            ),
        };
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            reply.len(),
            reply
        );
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.flush();
        return;
    }

    if let Some(dir) = static_dir.as_ref() {
        if let Some(rest) = path.strip_prefix("/static/") {
            let rest = rest.split(['?', '#']).next().unwrap_or("");
            serve_static(&mut stream, dir, rest);
            return;
        }
    }

    if path == "/" || path.starts_with("/?") {
        let body = INDEX_HTML
            .replace("__WS_URL__", &ws_url)
            .replace("__CHORUS_PROTO__", &chorus_proto::PROTO_MAJOR.to_string());
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let _ = stream.write_all(response.as_bytes());
    } else {
        let _ = stream
            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    }
    let _ = stream.flush();
}

/// 从 `--static-dir` 提供静态文件（用于 WASM 页面等前端资源），阻止路径穿越。
fn serve_static(stream: &mut TcpStream, dir: &std::path::Path, rest: &str) {
    let relative = std::path::Path::new(rest);
    let safe = !rest.is_empty()
        && !relative.is_absolute()
        && relative
            .components()
            .all(|component| matches!(component, std::path::Component::Normal(_)));
    if !safe {
        let _ = stream
            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        return;
    }
    let path = dir.join(relative);
    let Ok(body) = std::fs::read(&path) else {
        let _ = stream
            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        return;
    };
    let content_type = match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "wasm" => "application/wasm",
        "png" => "image/png",
        "svg" => "image/svg+xml",
        _ => "application/octet-stream",
    };
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(&body);
    let _ = stream.flush();
}

/// 处理一个 WebSocket 连接：每条文本消息是一条 NDJSON 命令。
///
/// 与 TCP 一致：订阅连接会独占（推送事件直到会话结束或客户端断开），
/// 因此页面用两条 WS：一条控制命令，一条订阅事件流。
pub fn handle_ws(
    stream: TcpStream,
    manager: Arc<SessionManager>,
    auth: Arc<Auth>,
    plugins: Arc<PluginManager>,
    secrets: Arc<Secrets>,
) {
    let _ = stream.set_nodelay(true);
    let Ok(mut ws) = tungstenite::accept(stream) else {
        return;
    };
    let mut authed = false;
    // 客户端可在请求里带 "frames": true，要求事件流走二进制 v1 帧（chorus-proto）
    let mut frames = false;
    loop {
        let message = match ws.read() {
            Ok(message) => message,
            Err(_) => return,
        };
        let tungstenite::Message::Text(text) = message else {
            continue;
        };
        let Ok(request) = serde_json::from_str::<serde_json::Value>(&text) else {
            let _ = ws.send(tungstenite::Message::Text(
                serde_json::json!({"ok": false, "error": "bad json"})
                    .to_string()
                    .into(),
            ));
            continue;
        };
        if request.get("frames").and_then(serde_json::Value::as_bool) == Some(true) {
            frames = true;
        }
        match crate::server::execute(
            &request,
            &manager,
            &auth,
            &plugins,
            &secrets,
            &mut authed,
            true,
        ) {
            crate::server::Outcome::Reply(reply) => {
                if ws
                    .send(tungstenite::Message::Text(reply.to_string().into()))
                    .is_err()
                {
                    return;
                }
            }
            crate::server::Outcome::Stream { reply, events } => {
                if ws
                    .send(tungstenite::Message::Text(reply.to_string().into()))
                    .is_err()
                {
                    return;
                }
                for record in events {
                    if frames {
                        let mut buf = Vec::new();
                        if chorus_proto::encode_record(&record, &mut buf).is_err() {
                            return;
                        }
                        if ws.send(tungstenite::Message::Binary(buf.into())).is_err() {
                            return;
                        }
                    } else {
                        let payload =
                            serde_json::json!({"type": "event", "record": record}).to_string();
                        if ws.send(tungstenite::Message::Text(payload.into())).is_err() {
                            return;
                        }
                    }
                }
                return;
            }
        }
    }
}

/// 极简页面：token 输入、会话列表、创建演示会话、输出与输入。
///
/// 支持 URL 参数便于自动化验证：`?token=<t>&demo=1`（自动连接并在无会话时建演示会话）。
const INDEX_HTML: &str = include_str!("../web/index.html");
