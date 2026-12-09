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
        let body = INDEX_HTML.replace("__WS_URL__", &ws_url);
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
const INDEX_HTML: &str = r#"<!doctype html>
<html lang="zh">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Chorus Web</title>
<style>
  * { box-sizing: border-box; }
  body { font-family: -apple-system, system-ui, sans-serif; margin: 0; display: flex; height: 100vh; }
  aside { width: 280px; border-right: 1px solid #ddd; padding: 12px; overflow: auto; }
  main { flex: 1; display: flex; flex-direction: column; padding: 12px; gap: 8px; min-width: 0; }
  #output { flex: 1; border: 1px solid #ddd; padding: 8px; overflow: auto; white-space: pre-wrap;
            font-family: ui-monospace, monospace; font-size: 13px; min-height: 120px; }
  #status { color: #666; font-size: 12px; min-height: 16px; }
  input, button { font-size: 13px; padding: 4px 8px; }
  .session { padding: 4px 6px; cursor: pointer; border-radius: 4px; }
  .session:hover { background: #f2f2f2; }
  .row { display: flex; gap: 6px; margin-bottom: 8px; }
  @media (max-width: 720px) {
    body { flex-direction: column; height: auto; min-height: 100vh; }
    aside { width: auto; border-right: none; border-bottom: 1px solid #ddd; max-height: 42vh; }
    main { min-height: 58vh; }
  }
</style>
</head>
<body>
<aside>
  <h3 style="margin-top:0">Chorus</h3>
  <div class="row"><input id="token" placeholder="pairing token" style="flex:1"></div>
  <div class="row"><button id="connect">连接</button><button id="refresh">刷新</button></div>
  <div class="row"><button id="demo">新建演示会话</button></div>
  <div id="sessions"></div>
  <h4 style="margin:14px 0 6px">插件</h4>
  <div id="plugins" style="font-size:13px;color:#444"></div>
  <div id="plugin-out" style="font-size:12px;color:#0a7;padding-top:4px"></div>
  <h4 style="margin:14px 0 6px">设备配对 / 凭据</h4>
  <div style="font-size:11px;color:#888;word-break:break-all">本机公钥：<span id="device-pubkey">(未连接)</span></div>
  <div class="row" style="margin-top:6px">
    <input id="peer-pubkey" placeholder="对端公钥 hex" style="flex:1">
    <button id="pair-init">发起配对</button>
  </div>
  <div id="pairing" style="font-size:12px;color:#333;margin-bottom:6px"></div>
  <div class="row"><button id="pair-confirm">确认配对并生成密文</button></div>
  <textarea id="pair-sealed" placeholder="对端密文（确认后生成；或粘贴对端发来的密文后点导入）"
    style="width:100%;height:48px;font-family:ui-monospace,monospace;font-size:11px"></textarea>
  <div class="row"><button id="pair-complete">导入并完成</button></div>
  <div class="row" style="margin-top:8px">
    <input id="vault-name" placeholder="凭据名" style="flex:1">
    <input id="vault-value" placeholder="值" style="flex:1">
    <button id="vault-save">保存</button>
  </div>
  <div id="vault-list" style="font-size:12px;color:#444"></div>
  <div style="font-size:11px;color:#999">凭据值不显示（脱敏），仅列出名称</div>
</aside>
<main>
  <div id="status">未连接</div>
  <div id="info" style="color:#888;font-size:12px"></div>
  <div id="output">（输出）</div>
  <div class="row"><input id="input" placeholder="输入内容，回车发送" style="flex:1"><button id="send">发送</button></div>
</main>
<script>
const WS_URL = "__WS_URL__";
const params = new URLSearchParams(location.search);
const presetSession = params.get("session");
let ctrl = null, events = null, session = null, output = "", token = "", autoDemoDone = false;
let outputs = {}; let sessionsCache = []; let infoText = ""; let autoRunDone = false;
let pendingSubscribe = null; let pairing = { id: null, code: null };
const $ = (id) => document.getElementById(id);
const log = (text) => { $("status").textContent = text; };
const strip = (s) => s.replace(/\x1b\[[0-9;?]*[A-Za-z]/g, "").replace(/\x1b\][^\x07\x1b]*[\x07\x1b]/g, "");
function send(obj) { if (ctrl && ctrl.readyState === 1) ctrl.send(JSON.stringify(obj)); }
function render() { $("output").textContent = strip(output).slice(-20000); $("output").scrollTop = 1e9; }
function drawSessions(rows) {
  sessionsCache = rows;
  const box = $("sessions"); box.innerHTML = "";
  rows.forEach((s) => {
    const div = document.createElement("div");
    div.className = "session";
    const state = s.exit_code === null || s.exit_code === undefined ? "running" : ("exit=" + s.exit_code);
    div.textContent = (s.id || "?") + (s.agent ? " · " + s.agent + " · " + state : "");
    div.onclick = () => subscribeSession(s.id);
    box.appendChild(div);
  });
  $("info").textContent = infoText + " · sessions=" + rows.length;
}
function applyEvent(record) {
  const e = record && record.event;
  if (!e) return;
  if (e.PtyChunk && e.PtyChunk.data) {
    output += String.fromCharCode.apply(null, e.PtyChunk.data);
  } else if (e.SessionExited) {
    log("会话已退出 code=" + e.SessionExited.code);
  }
}
function openEventStream(id, from) {
  if (events) { try { events.close(); } catch (e) {} }
  events = new WebSocket(WS_URL);
  events.onopen = () => {
    events.send(JSON.stringify({cmd: "hello", token}));
    events.send(JSON.stringify({cmd: "subscribe", session: id, from}));
  };
  events.onmessage = (ev) => {
    let msg; try { msg = JSON.parse(ev.data); } catch { return; }
    if (msg.replay) { output = ""; for (const r of msg.replay) applyEvent(r); render(); }
    if (msg.type === "event") { applyEvent(msg.record); render(); }
    if (msg.ok === false) log("订阅错误: " + (msg.error || "?"));
  };
  events.onclose = () => { log("订阅连接断开，1s 后重连"); setTimeout(() => { if (session === id) subscribeSession(id); }, 1000); };
  log("订阅 " + id);
}
function subscribeSession(id) {
  if (session && session !== id) outputs[session] = output;
  session = id; output = outputs[id] || ""; render();
  pendingSubscribe = id;
  // 先取快照：若日志被压缩则用尾部填屏，再从 last_seq+1 续订
  send({cmd: "snapshot", session: id, tail_bytes: 8192});
}
function connect() {
  token = ($("token").value || "").trim();
  if (!token) { log("请填写 token"); return; }
  ctrl = new WebSocket(WS_URL);
  ctrl.onopen = () => ctrl.send(JSON.stringify({cmd: "hello", token}));
  ctrl.onmessage = (ev) => {
    let msg; try { msg = JSON.parse(ev.data); } catch { return; }
    if (msg.authenticated) {
      log("已连接");
      send({cmd: "info"});
      send({cmd: "list"});
      send({cmd: "plugins"});
      send({cmd: "device-pubkey"});
      send({cmd: "vault-list"});
    }
    else if (msg.ok === false) log("错误: " + (msg.error || "?"));
    if (msg.result !== undefined && msg.ok) {
      $("plugin-out").textContent = "插件返回: " + msg.result;
      log("插件返回: " + msg.result);
    }
    if (msg.pubkey) { $("device-pubkey").textContent = msg.pubkey; }
    if (msg.names) {
      const box = $("vault-list"); box.innerHTML = "";
      if (msg.names.length === 0) box.textContent = "（保险库为空）";
      msg.names.forEach((n) => { const d = document.createElement("div"); d.textContent = "· " + n; box.appendChild(d); });
    }
    if (msg.code !== undefined && msg.id && msg.peer) {
      pairing = { id: msg.id, code: msg.code };
      $("pairing").textContent = "配对 id=" + msg.id + " · 短码 SAS=" + msg.code + "（与对端比对后确认）";
      log("配对已发起，比对短码后确认");
    }
    if (msg.sealed) { $("pair-sealed").value = msg.sealed; log("已确认，请把密文发给对端"); }
    if (msg.imported !== undefined) { log("配对完成，导入 " + msg.imported + " 条凭据"); send({cmd:"vault-list"}); pairing = { id:null, code:null }; $("pairing").textContent = ""; }
    if (msg.value !== undefined && msg.ok && msg.value === null) { /* vault-get miss */ }
    if (msg.snapshot && pendingSubscribe === msg.snapshot.id) {
      const snap = msg.snapshot;
      const id = snap.id;
      pendingSubscribe = null;
      if (snap.truncated) {
        output = snap.tail || "";
        render();
        log("已从快照恢复（历史被压缩）: " + id);
      }
      openEventStream(id, snap.truncated ? (snap.last_seq + 1) : 0);
    }
    if (msg.plugins && Array.isArray(msg.plugins)) {
      const box = $("plugins"); box.innerHTML = "";
      if (msg.plugins.length === 0) box.textContent = "（无插件）";
      msg.plugins.forEach((p) => {
        const div = document.createElement("div");
        div.className = "session";
        div.textContent = (p.id || p.dir || "?") + " · " + (p.status || "?");
        div.title = p.error || "";
        if (p.status === "ready") div.onclick = () => send({cmd: "plugin-run", id: p.id});
        box.appendChild(div);
        if (!autoRunDone && params.get("runplugin") === p.id && p.status === "ready") {
          autoRunDone = true;
          send({cmd: "plugin-run", id: p.id});
        }
      });
    }
    if (msg.sessions && presetSession && !pendingSubscribe && !session) {
      subscribeSession(presetSession);
    }
    if (msg.version) {
      infoText = "v" + msg.version + " · proto=" + msg.proto + " · sessions=" + msg.session_count + " · plugins=" + msg.plugins + " · devices=" + msg.devices;
      $("info").textContent = infoText;
    }
    if (Array.isArray(msg.sessions)) {
      drawSessions(msg.sessions);
      if (params.get("demo") === "1" && !autoDemoDone && !presetSession && msg.sessions.length === 0) {
        autoDemoDone = true;
        send({cmd: "create", program: "sh", args: ["-c", "printf 'hello from web\\n'; while read line; do printf 'echo:%s\\n' \"$line\"; done"], agent: "demo-agent", workspace: "/tmp"});
      }
    }
    if (msg.session) { log("已创建 " + msg.session); send({cmd: "list"}); subscribeSession(msg.session); }
  };
  ctrl.onclose = () => { log("控制连接断开，1s 后重连"); setTimeout(() => { if (token) connect(); }, 1000); };
}
$("connect").onclick = connect;
$("refresh").onclick = () => send({cmd: "list"});
$("demo").onclick = () => send({cmd: "create", program: "sh", args: ["-c", "printf 'hello from web\\n'; while read line; do printf 'echo:%s\\n' \"$line\"; done"], agent: "demo-agent", workspace: "/tmp"});
$("send").onclick = () => { if (session) { send({cmd: "input", session, data: $("input").value + "\n"}); $("input").value = ""; } };
$("input").addEventListener("keydown", (e) => { if (e.key === "Enter") $("send").click(); });
$("pair-init").onclick = () => send({cmd: "pair-initiate", peer: $("peer-pubkey").value.trim()});
$("pair-confirm").onclick = () => { if (pairing.id) send({cmd: "pair-confirm", id: pairing.id}); else log("先发起配对"); };
$("pair-complete").onclick = () => {
  const sealed = $("pair-sealed").value.trim();
  if (!pairing.id) { log("先发起并确认配对"); return; }
  send({cmd: "pair-complete", id: pairing.id, sealed});
};
$("vault-save").onclick = () => {
  const name = $("vault-name").value.trim(), value = $("vault-value").value;
  if (!name) { log("凭据名不能为空"); return; }
  send({cmd: "vault-set", name, value});
  setTimeout(() => send({cmd: "vault-list"}), 200);
};
$("token").value = params.get("token") || localStorage.getItem("chorus-token") || "";
if ($("token").value) connect();
setInterval(() => { if (ctrl && ctrl.readyState === 1) send({cmd: "list"}); }, 2000);
$("token").addEventListener("change", () => localStorage.setItem("chorus-token", $("token").value.trim()));
</script>
</body>
</html>
"#;
