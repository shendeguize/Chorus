//! S7：浏览器端 WASM 客户端原型（不依赖 wasm-bindgen，手写 JS 胶水）。
//!
//! wasm 侧负责：token、JSON 解析、状态机（hello → list → subscribe）、多会话切换；
//! JS 侧负责：WebSocket 收发（控制/事件两条通道）、内存读写（alloc/dealloc）。
//!
//! 设计要点：daemon 的 subscribe 会把连接独占成推送流，因此控制与事件必须分通道；
//! 切换会话时事件通道需要重连（本模块导出 want_event 让 JS 负责建立新连接）。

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
static mut LAST_SERVER: String = String::new();
static mut AUTHED: bool = false;
static mut SESSION_COUNT: usize = 0;
static mut SESSION_IDS: Vec<String> = Vec::new();
static mut CURRENT: usize = usize::MAX;
static mut REQUEST_EVENT: bool = false;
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

/// 启动：保存 token 并打开控制通道。
#[no_mangle]
pub extern "C" fn start(url_ptr: *const u8, url_len: usize, token_ptr: *const u8, token_len: usize) {
    let url = unsafe { std::slice::from_raw_parts(url_ptr, url_len) };
    let token = unsafe { std::slice::from_raw_parts(token_ptr, token_len) };
    unsafe {
        TOKEN = String::from_utf8_lossy(token).into_owned();
        LAST_SERVER = String::from_utf8_lossy(url).into_owned();
        AUTHED = false;
        SESSION_COUNT = 0;
        SESSION_IDS.clear();
        CURRENT = usize::MAX;
        REQUEST_EVENT = false;
        EVENT_COUNT = 0;
        OUTPUT.clear();
    }
    unsafe { js_open(url_ptr, url_len, CTRL) };
}

/// JS 在某个通道 open 后调用。
#[no_mangle]
pub extern "C" fn on_ws_open(channel: i32) {
    if channel == CTRL {
        send_hello(CTRL);
    } else if channel == EVENT {
        unsafe { REQUEST_EVENT = false };
        send_hello(EVENT);
        if let Some(id) = current_session_id() {
            let subscribe = json!({"cmd":"subscribe","session":id,"from":0}).to_string();
            send(&subscribe, EVENT);
        }
    }
}

/// JS 轮询：是否需要（重新）建立事件通道。
#[no_mangle]
pub extern "C" fn want_event() -> i32 {
    unsafe { REQUEST_EVENT as i32 }
}

/// 当前会话下标（usize::MAX 表示未选中）。
#[no_mangle]
pub extern "C" fn current_index() -> usize {
    unsafe { CURRENT }
}

/// 切换会话；返回 1 表示成功（JS 需重建事件通道）。
#[no_mangle]
pub extern "C" fn select_session(index: usize) -> i32 {
    let ids = unsafe { SESSION_IDS.clone() };
    if index >= ids.len() {
        return 0;
    }
    unsafe {
        CURRENT = index;
        OUTPUT.clear();
        EVENT_COUNT = 0;
        REQUEST_EVENT = true;
    }
    1
}

/// 向当前会话写入输入（JS 传入 UTF-8 字节）。
#[no_mangle]
pub extern "C" fn send_input(ptr: *const u8, len: usize) {
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    let text = String::from_utf8_lossy(bytes);
    let Some(session) = current_session_id() else {
        return;
    };
    let payload = json!({"cmd":"input","session":session,"data":text}).to_string();
    send(&payload, CTRL);
}

/// 已认证。
#[no_mangle]
pub extern "C" fn authenticated() -> i32 {
    unsafe { AUTHED as i32 }
}

/// 会话数量。
#[no_mangle]
pub extern "C" fn session_count() -> usize {
    unsafe { SESSION_COUNT }
}

/// 已收到的事件数。
#[no_mangle]
pub extern "C" fn event_count() -> usize {
    unsafe { EVENT_COUNT }
}

/// 输出缓冲指针。
#[no_mangle]
pub extern "C" fn output_ptr() -> *const u8 {
    unsafe { OUTPUT.as_ptr() }
}

/// 输出缓冲长度。
#[no_mangle]
pub extern "C" fn output_len() -> usize {
    unsafe { OUTPUT.len() }
}

/// JS 在收到 WS 消息后调用。
#[no_mangle]
pub extern "C" fn on_ws_message(ptr: *const u8, len: usize, channel: i32) {
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    let Ok(value) = serde_json::from_slice::<Value>(bytes) else {
        return;
    };
    if value.get("authenticated").and_then(Value::as_bool) == Some(true) && channel == CTRL {
        unsafe { AUTHED = true };
        send("{\"cmd\":\"list\"}", CTRL);
    }
    if channel == CTRL {
        if let Some(sessions) = value.get("sessions").and_then(Value::as_array) {
            let ids: Vec<String> = sessions
                .iter()
                .filter_map(|s| s.get("id").and_then(Value::as_str).map(str::to_string))
                .collect();
            unsafe {
                SESSION_COUNT = ids.len();
                SESSION_IDS = ids;
            }
            let current = unsafe { CURRENT };
            if (current == usize::MAX || current >= unsafe { SESSION_COUNT })
                && unsafe { SESSION_COUNT } > 0
            {
                unsafe {
                    CURRENT = 0;
                    REQUEST_EVENT = true;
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

fn current_session_id() -> Option<String> {
    let index = unsafe { CURRENT };
    let ids = unsafe { SESSION_IDS.clone() };
    ids.get(index).cloned()
}

fn send_hello(channel: i32) {
    let hello = json!({"cmd":"hello","token": unsafe { TOKEN.clone() }}).to_string();
    send(&hello, channel);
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

fn send(json: &str, channel: i32) {
    unsafe { js_send(json.as_ptr(), json.len(), channel) };
}

fn log_line(message: &str) {
    unsafe { js_log(message.as_ptr(), message.len()) };
}
