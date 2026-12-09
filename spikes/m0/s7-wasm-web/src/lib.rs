//! S7：浏览器端 WASM 客户端原型（不依赖 wasm-bindgen，手写 JS 胶水）。
//!
//! wasm 侧负责：保存 token、JSON 解析、状态机（hello → list）；
//! JS 侧负责：WebSocket 收发、内存读写（通过 alloc/dealloc 导出）。
//!
//! 目标：验证「WASM 直接复用协议/JSON 逻辑 + 浏览器 WS」可行。

#![allow(static_mut_refs)]

use serde_json::{Value, json};

#[link(wasm_import_module = "env")]
extern "C" {
    fn js_open(url_ptr: *const u8, url_len: usize, channel: i32);
    fn js_send(data_ptr: *const u8, data_len: usize, channel: i32);
    fn js_log(msg_ptr: *const u8, msg_len: usize);
}

const CTRL: i32 = 0;
const EVENT: i32 = 1;

static mut TOKEN: String = String::new();
static mut SESSION_COUNT: usize = 0;
static mut AUTHED: bool = false;
static mut LAST_SERVER: String = String::new();
static mut SUBSCRIBED: bool = false;
static mut SESSION_ID: String = String::new();
static mut EVENT_COUNT: usize = 0;
static mut OUTPUT: String = String::new();

/// 分配 guest 内存供 JS 写入（返回指针）。
#[no_mangle]
pub extern "C" fn alloc(len: usize) -> *mut u8 {
    let mut buffer = Vec::<u8>::with_capacity(len.max(1));
    let ptr = buffer.as_mut_ptr();
    std::mem::forget(buffer);
    ptr
}

/// 释放 alloc 分配的内存。
#[no_mangle]
pub extern "C" fn dealloc(ptr: *mut u8, len: usize) {
    unsafe {
        drop(Vec::from_raw_parts(ptr, 0, len.max(1)));
    }
}

/// 启动：保存 token 并打开 WebSocket。
#[no_mangle]
pub extern "C" fn start(url_ptr: *const u8, url_len: usize, token_ptr: *const u8, token_len: usize) {
    let url = unsafe { std::slice::from_raw_parts(url_ptr, url_len) };
    let token = unsafe { std::slice::from_raw_parts(token_ptr, token_len) };
    unsafe {
        TOKEN = String::from_utf8_lossy(token).into_owned();
        SESSION_COUNT = 0;
        AUTHED = false;
        SUBSCRIBED = false;
        SESSION_ID.clear();
        EVENT_COUNT = 0;
        OUTPUT.clear();
        LAST_SERVER = String::from_utf8_lossy(url).into_owned();
    }
    unsafe {
        js_open(url_ptr, url_len, CTRL);
        js_open(url_ptr, url_len, EVENT);
    }
}

/// JS 在某个通道 WS open 后调用。
#[no_mangle]
pub extern "C" fn on_ws_open(channel: i32) {
    if channel == CTRL {
        let hello = json!({"cmd":"hello","token": unsafe { TOKEN.clone() }}).to_string();
        send(&hello, CTRL);
    }
}

/// JS 在收到 WS 消息后调用。
#[no_mangle]
pub extern "C" fn on_ws_message(ptr: *const u8, len: usize, channel: i32) {
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    let Ok(value) = serde_json::from_slice::<Value>(bytes) else {
        return;
    };
    if value.get("authenticated").and_then(Value::as_bool) == Some(true) && channel == CTRL {
        unsafe {
            AUTHED = true;
        }
        send("{\"cmd\":\"list\"}", CTRL);
    }
    if channel == CTRL {
        if let Some(sessions) = value.get("sessions").and_then(Value::as_array) {
        unsafe {
            SESSION_COUNT = sessions.len();
        }
        let subscribed = unsafe { SUBSCRIBED };
        if !subscribed {
            if let Some(first) = sessions.first().and_then(|s| s.get("id")).and_then(Value::as_str)
            {
                let hello = json!({"cmd":"hello","token": unsafe { TOKEN.clone() }}).to_string();
                let subscribe = json!({"cmd":"subscribe","session":first,"from":0}).to_string();
                unsafe {
                    SUBSCRIBED = true;
                    SESSION_ID = first.to_string();
                }
                // 事件通道先认证，再订阅（该连接随后被 daemon 独占用于推送）
                send(&hello, EVENT);
                send(&subscribe, EVENT);
            }
        }
        }
    }
    if let Some(replay) = value.get("replay").and_then(Value::as_array) {
        for record in replay {
            append_chunk(record);
        }
    }
    if value.get("type").and_then(Value::as_str) == Some("event") {
        if let Some(record) = value.get("record") {
            append_chunk(record);
        }
    }
    if let Some(error) = value.get("error").and_then(Value::as_str) {
        log_line(&format!("ws error: {error}"));
    }
}

fn append_chunk(record: &Value) {
    let Some(data) = record.pointer("/event/PtyChunk/data").and_then(Value::as_array) else {
        return;
    };
    let bytes: Vec<u8> = data
        .iter()
        .filter_map(Value::as_u64)
        .map(|v| v as u8)
        .collect();
    unsafe {
        OUTPUT.push_str(&String::from_utf8_lossy(&bytes));
        EVENT_COUNT += 1;
    }
}

/// 向当前会话写入输入（JS 传入 UTF-8 字节）。
#[no_mangle]
pub extern "C" fn send_input(ptr: *const u8, len: usize) {
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    let text = String::from_utf8_lossy(bytes);
    let session = unsafe { SESSION_ID.clone() };
    if session.is_empty() {
        return;
    }
    let payload = json!({"cmd":"input","session":session,"data":text}).to_string();
    send(&payload, CTRL);
}

/// 已订阅会话的事件数。
#[no_mangle]
pub extern "C" fn event_count() -> usize {
    unsafe { EVENT_COUNT }
}

/// 输出缓冲指针（JS 读取用）。
#[no_mangle]
pub extern "C" fn output_ptr() -> *const u8 {
    unsafe { OUTPUT.as_ptr() }
}

/// 输出缓冲长度。
#[no_mangle]
pub extern "C" fn output_len() -> usize {
    unsafe { OUTPUT.len() }
}

/// 已认证。
#[no_mangle]
pub extern "C" fn authenticated() -> i32 {
    unsafe { AUTHED as i32 }
}

/// 会话数量（list 结果）。
#[no_mangle]
pub extern "C" fn session_count() -> usize {
    unsafe { SESSION_COUNT }
}

/// 最近一次连接地址（调试用）。
#[no_mangle]
pub extern "C" fn server_len() -> usize {
    unsafe { LAST_SERVER.len() }
}

fn send(json: &str, channel: i32) {
    unsafe { js_send(json.as_ptr(), json.len(), channel) };
}

fn log_line(message: &str) {
    unsafe { js_log(message.as_ptr(), message.len()) };
}
