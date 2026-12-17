//! 浏览器端 WASM 客户端（正式 crate，替代 S7 spike）。
//!
//! 设计：wasm32 目标下导出控制/事件双通道状态机（hello → list → subscribe、切换会话、
//! 输入、自动重连）；事件流走 `chorus-proto` 二进制 v1 帧。host 目标仅保留可测试的纯逻辑。

#![allow(static_mut_refs)]
// 该 crate 与 JS 共享线性内存，必须使用少量 unsafe（alloc/dealloc）；无其它 unsafe 用途。

#[cfg(target_arch = "wasm32")]
mod wasm_impl {
    use serde_json::{json, Value};

    #[link(wasm_import_module = "env")]
    extern "C" {
        fn js_open(url_ptr: *const u8, url_len: usize, channel: i32);
        fn js_send(data_ptr: *const u8, data_len: usize, channel: i32);
        fn js_log(msg_ptr: *const u8, msg_len: usize);
        fn js_now_ms() -> u64;
    }

    const CTRL: i32 = 0;
    const EVENT: i32 = 1;

    static mut TOKEN: String = String::new();
    static mut LAST_SERVER: String = String::new();
    static mut AUTHED: bool = false;
    /// 是否在 list 里附带磁盘上的历史会话（TUI --all / 桌面 SetHistory / Web session-all 都有；
    /// v0.9.160 之前 WASM 没有）。
    static mut INCLUDE_HISTORY: bool = false;
    static mut SESSION_COUNT: usize = 0;
    static mut SESSION_IDS: Vec<String> = Vec::new();
    static mut CURRENT: usize = usize::MAX;
    static mut CURRENT_ID: String = String::new();
    static mut REQUEST_CTRL: bool = false;
    static mut REQUEST_EVENT: bool = false;
    static mut RECONNECTS: usize = 0;
    static mut EVENT_COUNT: usize = 0;
    static mut OUTPUT: String = String::new();
    static mut LAST_ERROR: String = String::new();
    static mut LAST_SESSION: String = String::new();
    static mut DEVICE_PUBKEY: String = String::new();
    static mut PAIRING_ID: String = String::new();
    static mut PAIRING_CODE: String = String::new();
    static mut SEALED_FOR_PEER: String = String::new();
    static mut VAULT_NAMES: String = String::new();
    static mut IMPORTED: usize = 0;
    static mut SESSIONS_TEXT: String = String::new();
    static mut AGENTS_TEXT: String = String::new();
    static mut AGENTS: Vec<(String, String, bool)> = Vec::new();
    static mut SIZE_TEXT: String = String::new();
    static mut APPROVAL_TEXT: String = String::new();
    /// 历史日志已压缩的提示（空 = 未压缩）。TUI/桌面/Web 都有这条提示，
    /// WASM 的 `on_ws_binary` 曾用 `_ => {}` 把 LogTruncated 静默丢掉（v0.9.145 补）。
    static mut TRUNCATED_TEXT: String = String::new();
    static mut PENDING_SELECT: String = String::new();
    static mut POLICY_TEXT: String = String::new();
    static mut STORAGE_TEXT: String = String::new();
    static mut DOCTOR_TEXT: String = String::new();
    static mut ENDPOINTS_TEXT: String = String::new();
    static mut CONFIG_TEXT: String = String::new();
    static mut RESULTS_TEXT: String = String::new();
    static mut RESULTS_MARKDOWN: String = String::new();
    static mut RESULTS_REFRESH_AT: u64 = 0;
    static mut CONFIG_JSON: String = String::new();
    static mut DIAGNOSTICS_TEXT: String = String::new();
    static mut AUDIT_TEXT: String = String::new();
    static mut AUDIT_SOURCE: String = String::new();
    /// 全量审计条目（本地过滤用，避免 set_source 后等网络往返）。
    static mut AUDIT_ALL: Vec<(String, String, String)> = Vec::new();
    static mut AUDIT_REQ_ID: u64 = 0;
    static mut AUDIT_SINCE_AGO_MS: u64 = 0;
    static mut AUDIT_REQUESTS: u32 = 0;
    static mut PLUGINS_TEXT: String = String::new();
    static mut PLUGIN_RESULT: String = String::new();
    static mut VAULT_STATUS: String = String::new();
    static mut PEERS_TEXT: String = String::new();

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
    pub extern "C" fn start(
        url_ptr: *const u8,
        url_len: usize,
        token_ptr: *const u8,
        token_len: usize,
    ) {
        let url = unsafe { std::slice::from_raw_parts(url_ptr, url_len) };
        let token = unsafe { std::slice::from_raw_parts(token_ptr, token_len) };
        unsafe {
            TOKEN = String::from_utf8_lossy(token).into_owned();
            LAST_SERVER = String::from_utf8_lossy(url).into_owned();
            AUTHED = false;
            SESSION_COUNT = 0;
            SESSION_IDS.clear();
            SESSIONS_TEXT.clear();
            AGENTS_TEXT.clear();
            AGENTS.clear();
            SIZE_TEXT.clear();
            APPROVAL_TEXT.clear();
            TRUNCATED_TEXT.clear();
            POLICY_TEXT.clear();
            STORAGE_TEXT.clear();
            DOCTOR_TEXT.clear();
            ENDPOINTS_TEXT.clear();
            CONFIG_TEXT.clear();
            RESULTS_TEXT.clear();
            RESULTS_MARKDOWN.clear();
            CONFIG_JSON.clear();
            DIAGNOSTICS_TEXT.clear();
            AUDIT_TEXT.clear();
            AUDIT_SOURCE.clear();
            AUDIT_SINCE_AGO_MS = 0;
            PENDING_SELECT.clear();
            CURRENT = usize::MAX;
            CURRENT_ID.clear();
            REQUEST_CTRL = false;
            REQUEST_EVENT = false;
            RECONNECTS = 0;
            EVENT_COUNT = 0;
            OUTPUT.clear();
        }
        unsafe { js_open(url_ptr, url_len, CTRL) };
    }

    /// JS 在某个通道 open 后调用。
    #[no_mangle]
    pub extern "C" fn on_ws_open(channel: i32) {
        if channel == CTRL {
            unsafe { REQUEST_CTRL = false };
            send_hello(CTRL);
        } else if channel == EVENT {
            unsafe { REQUEST_EVENT = false };
            send_hello(EVENT);
            let id = unsafe { CURRENT_ID.clone() };
            if !id.is_empty() {
                let subscribe = json!({"cmd":"subscribe","session":id,"from":0}).to_string();
                send(&subscribe, EVENT);
            }
        }
    }

    /// JS 在某个通道关闭后调用（触发自动重连）。
    #[no_mangle]
    pub extern "C" fn on_ws_closed(channel: i32) {
        unsafe {
            if channel == CTRL {
                AUTHED = false;
                REQUEST_CTRL = true;
            } else {
                REQUEST_EVENT = true;
            }
        }
    }

    /// JS 轮询：是否需要（重新）建立控制通道。
    #[no_mangle]
    pub extern "C" fn want_ctrl() -> i32 {
        unsafe { REQUEST_CTRL as i32 }
    }

    /// 重连次数（JS 在控制通道重新 open 后调用 `note_reconnect`）。
    #[no_mangle]
    pub extern "C" fn reconnect_count() -> usize {
        unsafe { RECONNECTS }
    }

    /// JS 在重连成功时调用。
    #[no_mangle]
    pub extern "C" fn note_reconnect() {
        unsafe { RECONNECTS += 1 };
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
            CURRENT_ID = ids[index].clone();
            OUTPUT.clear();
            EVENT_COUNT = 0;
            TRUNCATED_TEXT.clear();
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

    /// 新建会话：`sh -c <script>`（页面「新建会话」用）。
    #[no_mangle]
    pub extern "C" fn create_shell(script_ptr: *const u8, script_len: usize) {
        let script = unsafe { std::slice::from_raw_parts(script_ptr, script_len) };
        let script = String::from_utf8_lossy(script).into_owned();
        let request = json!({
            "cmd": "create",
            "program": "sh",
            "args": ["-c", script],
            "agent": "wasm",
            "workspace": "/tmp",
        })
        .to_string();
        unsafe { LAST_ERROR.clear() };
        send(&request, CTRL);
    }

    /// 新建会话：指定 program（用于验证错误提示）。
    #[no_mangle]
    pub extern "C" fn create_program(program_ptr: *const u8, program_len: usize) {
        let program = unsafe { std::slice::from_raw_parts(program_ptr, program_len) };
        let program = String::from_utf8_lossy(program).into_owned();
        let request = json!({
            "cmd": "create",
            "program": program,
            "agent": "wasm",
            "workspace": "/tmp",
        })
        .to_string();
        unsafe { LAST_ERROR.clear() };
        send(&request, CTRL);
    }

    /// 请求设备公钥并刷新凭据列表（连接后或面板打开时调用）。
    #[no_mangle]
    pub extern "C" fn refresh_identity() {
        send("{\"cmd\":\"device-pubkey\"}", CTRL);
        send("{\"cmd\":\"vault-list\"}", CTRL);
    }

    /// 发起配对（对端公钥 hex）。
    #[no_mangle]
    pub extern "C" fn pair_init(peer_ptr: *const u8, peer_len: usize) {
        let peer = unsafe { std::slice::from_raw_parts(peer_ptr, peer_len) };
        let request =
            json!({"cmd":"pair-initiate","peer":String::from_utf8_lossy(peer)}).to_string();
        unsafe {
            LAST_ERROR.clear();
            PAIRING_ID.clear();
            PAIRING_CODE.clear();
        }
        send(&request, CTRL);
    }

    /// 确认配对（返回发给对端的密文，写入 SEALED_FOR_PEER）。
    #[no_mangle]
    pub extern "C" fn pair_confirm() {
        let id = unsafe { PAIRING_ID.clone() };
        if id.is_empty() {
            return;
        }
        let request = json!({"cmd":"pair-confirm","id":id}).to_string();
        send(&request, CTRL);
    }

    /// 导入对端密文并完成配对。
    #[no_mangle]
    pub extern "C" fn pair_complete(sealed_ptr: *const u8, sealed_len: usize) {
        let sealed = unsafe { std::slice::from_raw_parts(sealed_ptr, sealed_len) };
        let id = unsafe { PAIRING_ID.clone() };
        let request = json!({
            "cmd":"pair-complete",
            "id":id,
            "sealed":String::from_utf8_lossy(sealed).trim(),
        })
        .to_string();
        unsafe { LAST_ERROR.clear() };
        send(&request, CTRL);
    }

    /// 写入凭据。
    #[no_mangle]
    pub extern "C" fn vault_set(
        name_ptr: *const u8,
        name_len: usize,
        value_ptr: *const u8,
        value_len: usize,
    ) {
        let name = unsafe { std::slice::from_raw_parts(name_ptr, name_len) };
        let value = unsafe { std::slice::from_raw_parts(value_ptr, value_len) };
        let request = json!({
            "cmd":"vault-set",
            "name":String::from_utf8_lossy(name),
            "value":String::from_utf8_lossy(value),
        })
        .to_string();
        unsafe { LAST_ERROR.clear() };
        send(&request, CTRL);
        send("{\"cmd\":\"vault-list\"}", CTRL);
    }

    /// 设备公钥（指针/长度）。
    #[no_mangle]
    pub extern "C" fn device_pubkey_ptr() -> *const u8 {
        unsafe { DEVICE_PUBKEY.as_ptr() }
    }

    #[no_mangle]
    pub extern "C" fn device_pubkey_len() -> usize {
        unsafe { DEVICE_PUBKEY.len() }
    }

    /// 配对短码（指针/长度）。
    #[no_mangle]
    pub extern "C" fn pairing_code_ptr() -> *const u8 {
        unsafe { PAIRING_CODE.as_ptr() }
    }

    #[no_mangle]
    pub extern "C" fn pairing_code_len() -> usize {
        unsafe { PAIRING_CODE.len() }
    }

    /// 确认后发给对端的密文（指针/长度）。
    #[no_mangle]
    pub extern "C" fn sealed_ptr() -> *const u8 {
        unsafe { SEALED_FOR_PEER.as_ptr() }
    }

    #[no_mangle]
    pub extern "C" fn sealed_len() -> usize {
        unsafe { SEALED_FOR_PEER.len() }
    }

    /// 凭据名列表（按行拼接，指针/长度）。
    #[no_mangle]
    pub extern "C" fn vault_names_ptr() -> *const u8 {
        unsafe { VAULT_NAMES.as_ptr() }
    }

    #[no_mangle]
    pub extern "C" fn vault_names_len() -> usize {
        unsafe { VAULT_NAMES.len() }
    }

    /// 最近一次配对导入条数。
    #[no_mangle]
    pub extern "C" fn imported_count() -> usize {
        unsafe { IMPORTED }
    }

    /// 调整当前会话 PTY 尺寸。
    #[no_mangle]
    pub extern "C" fn resize_session(rows: u32, cols: u32) {
        let session = unsafe { CURRENT_ID.clone() };
        if session.is_empty() {
            return;
        }
        let request = json!({
            "cmd":"resize",
            "session":session,
            "rows":rows as u16,
            "cols":cols as u16,
        })
        .to_string();
        send(&request, CTRL);
    }

    /// 当前 PTY 尺寸文本（`rows×cols`，来自 SessionResized 事件）。
    #[no_mangle]
    pub extern "C" fn size_text_ptr() -> *const u8 {
        unsafe { SIZE_TEXT.as_ptr() }
    }

    #[no_mangle]
    pub extern "C" fn size_text_len() -> usize {
        unsafe { SIZE_TEXT.len() }
    }

    /// 历史日志已压缩的提示（空 = 未压缩）。
    #[no_mangle]
    pub extern "C" fn truncated_text_ptr() -> *const u8 {
        unsafe { TRUNCATED_TEXT.as_ptr() }
    }

    #[no_mangle]
    pub extern "C" fn truncated_text_len() -> usize {
        unsafe { TRUNCATED_TEXT.len() }
    }

    /// 当前审批提示文本（空 = 无待审批）。
    #[no_mangle]
    pub extern "C" fn approval_text_ptr() -> *const u8 {
        unsafe { APPROVAL_TEXT.as_ptr() }
    }

    #[no_mangle]
    pub extern "C" fn approval_text_len() -> usize {
        unsafe { APPROVAL_TEXT.len() }
    }

    /// 提交审批结论（approved != 0 为批准）。
    #[no_mangle]
    pub extern "C" fn approval_resolve(approved: u32) {
        let session = unsafe { CURRENT_ID.clone() };
        if session.is_empty() {
            return;
        }
        let request = json!({
            "cmd":"approval-resolve",
            "session":session,
            "approved":approved != 0,
        })
        .to_string();
        send(&request, CTRL);
    }

    /// 刷新审批策略。
    #[no_mangle]
    pub extern "C" fn policy_refresh() {
        send("{\"cmd\":\"approval-policy\",\"action\":\"list\"}", CTRL);
    }

    /// 添加自动通过规则。
    #[no_mangle]
    pub extern "C" fn policy_add(ptr: *const u8, len: usize) {
        let workspace = unsafe { std::slice::from_raw_parts(ptr, len) };
        let request = json!({
            "cmd":"approval-policy",
            "action":"allow",
            "workspace":String::from_utf8_lossy(workspace),
        })
        .to_string();
        send(&request, CTRL);
    }

    /// 移除自动通过规则。
    #[no_mangle]
    pub extern "C" fn policy_remove(ptr: *const u8, len: usize) {
        let workspace = unsafe { std::slice::from_raw_parts(ptr, len) };
        let request = json!({
            "cmd":"approval-policy",
            "action":"deny",
            "workspace":String::from_utf8_lossy(workspace),
        })
        .to_string();
        send(&request, CTRL);
    }

    /// 审批策略文本（每行一条工作区前缀）。
    #[no_mangle]
    pub extern "C" fn policy_text_ptr() -> *const u8 {
        unsafe { POLICY_TEXT.as_ptr() }
    }

    #[no_mangle]
    pub extern "C" fn policy_text_len() -> usize {
        unsafe { POLICY_TEXT.len() }
    }

    /// 刷新统一安全审计。
    #[no_mangle]
    pub extern "C" fn audit_refresh() {
        let source = unsafe { AUDIT_SOURCE.clone() };
        let since_ago = unsafe { AUDIT_SINCE_AGO_MS };
        unsafe { AUDIT_REQ_ID = AUDIT_REQ_ID.wrapping_add(1) };
        let req_id = unsafe { AUDIT_REQ_ID };
        let mut request = json!({"cmd":"audit","limit":20,"audit_req_id":req_id});
        if !source.is_empty() {
            request["source"] = json!(source);
        }
        if since_ago > 0 {
            let now_ms = unsafe { js_now_ms() };
            request["since_ms"] = json!(now_ms.saturating_sub(since_ago));
        }
        unsafe { AUDIT_REQUESTS = AUDIT_REQUESTS.saturating_add(1) };
        send(&request.to_string(), CTRL);
    }

    /// 审计请求次数（用于验证重连后是否重新拉取状态）。
    #[no_mangle]
    pub extern "C" fn audit_request_count() -> u32 {
        unsafe { AUDIT_REQUESTS }
    }

    /// 设置审计时间窗口（距现在毫秒数；0 = 全部），并立即刷新。
    #[no_mangle]
    pub extern "C" fn audit_set_window(ago_ms: u32) {
        unsafe { AUDIT_SINCE_AGO_MS = u64::from(ago_ms) };
        audit_refresh();
    }

    /// 当前审计时间窗口（距现在毫秒数；0 = 全部）。
    #[no_mangle]
    pub extern "C" fn audit_window_ms() -> u32 {
        unsafe { AUDIT_SINCE_AGO_MS as u32 }
    }

    /// 设置审计来源筛选（空串 = 全部），并立即刷新。
    #[no_mangle]
    pub extern "C" fn audit_set_source(ptr: *const u8, len: usize) {
        let source = unsafe { std::slice::from_raw_parts(ptr, len) };
        let source = String::from_utf8_lossy(source).into_owned();
        unsafe { AUDIT_SOURCE = source };
        // 本地立即重渲染（不等网络往返）；后台请求仍会刷新全量缓存
        unsafe { render_audit_from_cache() };
        audit_refresh();
    }

    /// 用本地缓存（全量条目 + 当前来源筛选）立即重渲染审计文本。
    unsafe fn render_audit_from_cache() {
        let source = AUDIT_SOURCE.clone();
        let joined = AUDIT_ALL
            .iter()
            .filter(|(entry_source, _, _)| source.is_empty() || entry_source == &source)
            .map(|(entry_source, action, detail)| format!("{entry_source} {action} {detail}"))
            .collect::<Vec<_>>()
            .join("\n");
        AUDIT_TEXT = joined;
    }

    /// 最近一次审计请求的编号（调试/测试用）。
    #[no_mangle]
    pub extern "C" fn audit_last_req_id() -> u64 {
        unsafe { AUDIT_REQ_ID }
    }

    /// 统一审计文本（每行 `source action detail`）。
    #[no_mangle]
    pub extern "C" fn audit_text_ptr() -> *const u8 {
        unsafe { AUDIT_TEXT.as_ptr() }
    }

    #[no_mangle]
    pub extern "C" fn audit_text_len() -> usize {
        unsafe { AUDIT_TEXT.len() }
    }

    /// 刷新存储统计。
    #[no_mangle]
    pub extern "C" fn storage_refresh() {
        send("{\"cmd\":\"storage\"}", CTRL);
    }

    /// 存储统计文本。
    #[no_mangle]
    pub extern "C" fn storage_text_ptr() -> *const u8 {
        unsafe { STORAGE_TEXT.as_ptr() }
    }

    #[no_mangle]
    pub extern "C" fn storage_text_len() -> usize {
        unsafe { STORAGE_TEXT.len() }
    }

    /// 运行运行时自检。
    #[no_mangle]
    pub extern "C" fn doctor_refresh() {
        send("{\"cmd\":\"doctor\"}", CTRL);
    }

    /// 自检结果文本（每行 `[status] name detail`）。
    #[no_mangle]
    pub extern "C" fn doctor_text_ptr() -> *const u8 {
        unsafe { DOCTOR_TEXT.as_ptr() }
    }

    #[no_mangle]
    pub extern "C" fn doctor_text_len() -> usize {
        unsafe { DOCTOR_TEXT.len() }
    }

    /// 拉取诊断包。
    #[no_mangle]
    pub extern "C" fn diagnostics_refresh() {
        send("{\"cmd\":\"diagnostics\"}", CTRL);
    }

    /// 诊断包文本（JSON）。
    #[no_mangle]
    pub extern "C" fn diagnostics_text_ptr() -> *const u8 {
        unsafe { DIAGNOSTICS_TEXT.as_ptr() }
    }

    #[no_mangle]
    pub extern "C" fn diagnostics_text_len() -> usize {
        unsafe { DIAGNOSTICS_TEXT.len() }
    }

    /// 查找监听端点（info）。
    #[no_mangle]
    pub extern "C" fn info_refresh() {
        send("{\"cmd\":\"info\"}", CTRL);
    }

    /// 监听端点文本。
    #[no_mangle]
    pub extern "C" fn endpoints_text_ptr() -> *const u8 {
        unsafe { ENDPOINTS_TEXT.as_ptr() }
    }

    #[no_mangle]
    pub extern "C" fn endpoints_text_len() -> usize {
        unsafe { ENDPOINTS_TEXT.len() }
    }

    /// 拉取配置快照。
    #[no_mangle]
    pub extern "C" fn config_refresh() {
        send("{\"cmd\":\"config\"}", CTRL);
    }

    /// 配置摘要文本。
    #[no_mangle]
    pub extern "C" fn config_text_ptr() -> *const u8 {
        unsafe { CONFIG_TEXT.as_ptr() }
    }

    #[no_mangle]
    pub extern "C" fn config_text_len() -> usize {
        unsafe { CONFIG_TEXT.len() }
    }

    /// 配置快照 JSON（供页面展示明细）。
    #[no_mangle]
    pub extern "C" fn config_json_ptr() -> *const u8 {
        unsafe { CONFIG_JSON.as_ptr() }
    }

    #[no_mangle]
    pub extern "C" fn config_json_len() -> usize {
        unsafe { CONFIG_JSON.len() }
    }

    /// 拉取当前会话成果。
    #[no_mangle]
    pub extern "C" fn results_refresh() {
        let Some(session) = current_session_id() else {
            return;
        };
        let payload = json!({"cmd":"results","session":session}).to_string();
        send(&payload, CTRL);
    }

    /// 成果 Markdown 全文（页面用于下载）。
    #[no_mangle]
    pub extern "C" fn results_markdown_ptr() -> *const u8 {
        unsafe { RESULTS_MARKDOWN.as_ptr() }
    }

    #[no_mangle]
    pub extern "C" fn results_markdown_len() -> usize {
        unsafe { RESULTS_MARKDOWN.len() }
    }

    /// 成果摘要文本。
    #[no_mangle]
    pub extern "C" fn results_text_ptr() -> *const u8 {
        unsafe { RESULTS_TEXT.as_ptr() }
    }

    #[no_mangle]
    pub extern "C" fn results_text_len() -> usize {
        unsafe { RESULTS_TEXT.len() }
    }

    /// 本 wasm 客户端编译时使用的协议主版本。
    #[no_mangle]
    pub extern "C" fn proto_major() -> u32 {
        u32::from(chorus_proto::PROTO_MAJOR)
    }

    /// 发 list 请求：统一在这里读 INCLUDE_HISTORY，别处不得硬编码 list 载荷
    /// （否则会把「含历史」的结果覆盖成不含历史的）。
    fn send_list() {
        let all = unsafe { INCLUDE_HISTORY };
        let payload = if all {
            "{\"cmd\":\"list\",\"health\":true,\"all\":true}"
        } else {
            "{\"cmd\":\"list\",\"health\":true}"
        };
        send(payload, CTRL);
    }

    /// 刷新会话列表。
    #[no_mangle]
    pub extern "C" fn sessions_refresh() {
        send_list();
    }

    /// 是否包含历史会话（磁盘上已退出、不在内存里的）。
    #[no_mangle]
    pub extern "C" fn set_include_history(enabled: i32) {
        unsafe { INCLUDE_HISTORY = enabled != 0 };
    }

    #[no_mangle]
    pub extern "C" fn include_history() -> i32 {
        if unsafe { INCLUDE_HISTORY } {
            1
        } else {
            0
        }
    }

    /// 拉取 agent 适配器探测结果。
    #[no_mangle]
    pub extern "C" fn agents_refresh() {
        send("{\"cmd\":\"agents\",\"refresh\":true}", CTRL);
    }

    /// agent 列表文本：每行 `id|program|version或未安装`。
    #[no_mangle]
    pub extern "C" fn agents_text_ptr() -> *const u8 {
        unsafe { AGENTS_TEXT.as_ptr() }
    }

    #[no_mangle]
    pub extern "C" fn agents_text_len() -> usize {
        unsafe { AGENTS_TEXT.len() }
    }

    /// 用第 `index` 个已安装 agent 新建会话（工作区由调用方提供）。
    #[no_mangle]
    pub extern "C" fn create_agent_in(
        index: usize,
        workspace_ptr: *const u8,
        workspace_len: usize,
    ) -> i32 {
        let workspace = unsafe {
            String::from_utf8_lossy(std::slice::from_raw_parts(workspace_ptr, workspace_len))
                .trim()
                .to_string()
        };
        let workspace = if workspace.is_empty() {
            "/tmp".to_string()
        } else {
            workspace
        };
        create_agent_with_workspace(index, &workspace)
    }

    /// 用第 `index` 个已安装 agent 新建会话（工作区 /tmp）。
    #[no_mangle]
    pub extern "C" fn create_agent(index: usize) -> i32 {
        create_agent_with_workspace(index, "/tmp")
    }

    fn create_agent_with_workspace(index: usize, workspace: &str) -> i32 {
        let agents = unsafe { AGENTS.clone() };
        let Some((id, program, installed)) = agents.get(index).cloned() else {
            unsafe { LAST_ERROR = "agent 下标越界".into() };
            return 0;
        };
        if !installed || program.is_empty() {
            unsafe { LAST_ERROR = format!("{id} 未安装") };
            return 0;
        }
        let request = json!({
            "cmd": "create",
            "program": program,
            "args": [],
            "agent": id,
            "workspace": workspace,
        })
        .to_string();
        unsafe { LAST_ERROR.clear() };
        send(&request, CTRL);
        1
    }

    /// 用 shell 脚本新建会话（工作区由调用方提供）。
    #[no_mangle]
    pub extern "C" fn create_shell_in(
        script_ptr: *const u8,
        script_len: usize,
        workspace_ptr: *const u8,
        workspace_len: usize,
    ) {
        let script = unsafe {
            String::from_utf8_lossy(std::slice::from_raw_parts(script_ptr, script_len)).into_owned()
        };
        let workspace = unsafe {
            String::from_utf8_lossy(std::slice::from_raw_parts(workspace_ptr, workspace_len))
                .trim()
                .to_string()
        };
        let workspace = if workspace.is_empty() {
            "/tmp".to_string()
        } else {
            workspace
        };
        let request = json!({
            "cmd": "create",
            "program": "sh",
            "args": ["-c", script],
            "agent": "wasm",
            "workspace": workspace,
        })
        .to_string();
        unsafe { LAST_ERROR.clear() };
        send(&request, CTRL);
    }

    /// 恢复中断会话（daemon `resume`）。
    #[no_mangle]
    pub extern "C" fn resume_session(id_ptr: *const u8, id_len: usize) {
        let id = unsafe { std::slice::from_raw_parts(id_ptr, id_len) };
        let request = json!({"cmd":"resume","session":String::from_utf8_lossy(id)}).to_string();
        unsafe { LAST_ERROR.clear() };
        send(&request, CTRL);
    }

    /// 会话列表文本（`id|agent|state` 每行一条）。
    #[no_mangle]
    pub extern "C" fn sessions_text_ptr() -> *const u8 {
        unsafe { SESSIONS_TEXT.as_ptr() }
    }

    #[no_mangle]
    pub extern "C" fn sessions_text_len() -> usize {
        unsafe { SESSIONS_TEXT.len() }
    }

    /// 刷新插件列表。
    #[no_mangle]
    pub extern "C" fn plugins_refresh() {
        send("{\"cmd\":\"plugins\"}", CTRL);
    }

    /// 运行插件（id）。
    #[no_mangle]
    pub extern "C" fn plugin_run(id_ptr: *const u8, id_len: usize) {
        let id = unsafe { std::slice::from_raw_parts(id_ptr, id_len) };
        let request = json!({"cmd":"plugin-run","id":String::from_utf8_lossy(id)}).to_string();
        unsafe {
            LAST_ERROR.clear();
            PLUGIN_RESULT.clear();
        }
        send(&request, CTRL);
    }

    /// 插件列表文本（`id|kind|status` 每行一条）。
    #[no_mangle]
    pub extern "C" fn plugins_text_ptr() -> *const u8 {
        unsafe { PLUGINS_TEXT.as_ptr() }
    }

    #[no_mangle]
    pub extern "C" fn plugins_text_len() -> usize {
        unsafe { PLUGINS_TEXT.len() }
    }

    /// 最近一次插件运行结果文本。
    #[no_mangle]
    pub extern "C" fn plugin_result_ptr() -> *const u8 {
        unsafe { PLUGIN_RESULT.as_ptr() }
    }

    #[no_mangle]
    pub extern "C" fn plugin_result_len() -> usize {
        unsafe { PLUGIN_RESULT.len() }
    }

    /// 刷新同步状态（vault-status + peers）。
    #[no_mangle]
    pub extern "C" fn sync_status_refresh() {
        send("{\"cmd\":\"vault-status\"}", CTRL);
        send("{\"cmd\":\"peers\"}", CTRL);
    }

    /// 轮换主密钥（完成后自动刷新状态）。
    #[no_mangle]
    pub extern "C" fn vault_rotate() {
        unsafe { LAST_ERROR.clear() };
        send("{\"cmd\":\"vault-rotate\"}", CTRL);
        send("{\"cmd\":\"vault-status\"}", CTRL);
        send("{\"cmd\":\"peers\"}", CTRL);
    }

    /// 同步状态文本（版本/条数/冲突/epoch）。
    #[no_mangle]
    pub extern "C" fn vault_status_ptr() -> *const u8 {
        unsafe { VAULT_STATUS.as_ptr() }
    }

    #[no_mangle]
    pub extern "C" fn vault_status_len() -> usize {
        unsafe { VAULT_STATUS.len() }
    }

    /// 已配对设备文本（每行一台）。
    #[no_mangle]
    pub extern "C" fn peers_text_ptr() -> *const u8 {
        unsafe { PEERS_TEXT.as_ptr() }
    }

    #[no_mangle]
    pub extern "C" fn peers_text_len() -> usize {
        unsafe { PEERS_TEXT.len() }
    }

    /// 最近一次错误文本（指针/长度）。
    #[no_mangle]
    pub extern "C" fn last_error_ptr() -> *const u8 {
        unsafe { LAST_ERROR.as_ptr() }
    }

    /// 最近一次错误文本长度（0 表示无错误）。
    #[no_mangle]
    pub extern "C" fn last_error_len() -> usize {
        unsafe { LAST_ERROR.len() }
    }

    /// 最近创建的会话 id（指针/长度）。
    #[no_mangle]
    pub extern "C" fn last_session_ptr() -> *const u8 {
        unsafe { LAST_SESSION.as_ptr() }
    }

    /// 最近创建的会话 id 长度。
    #[no_mangle]
    pub extern "C" fn last_session_len() -> usize {
        unsafe { LAST_SESSION.len() }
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
        if channel == CTRL {
            if let Some(pubkey) = value.get("pubkey").and_then(Value::as_str) {
                unsafe { DEVICE_PUBKEY = pubkey.to_string() };
            }
            if let Some(code) = value.get("code").and_then(Value::as_str) {
                unsafe { PAIRING_CODE = code.to_string() };
            }
            if let Some(id) = value.get("id").and_then(Value::as_str) {
                unsafe { PAIRING_ID = id.to_string() };
            }
            if let Some(sealed) = value.get("sealed").and_then(Value::as_str) {
                unsafe { SEALED_FOR_PEER = sealed.to_string() };
            }
            if let Some(imported) = value.get("imported").and_then(Value::as_u64) {
                unsafe { IMPORTED = imported as usize };
                send("{\"cmd\":\"vault-list\"}", CTRL);
            }
            if value.get("version").is_some() && value.get("key_epoch").is_some() {
                let text = format!(
                    "保险库版本 {} · 凭据 {} 条 · 冲突 {} · epoch {}",
                    value.get("version").and_then(Value::as_u64).unwrap_or(0),
                    value.get("count").and_then(Value::as_u64).unwrap_or(0),
                    value.get("conflicts").and_then(Value::as_u64).unwrap_or(0),
                    value.get("key_epoch").and_then(Value::as_u64).unwrap_or(0),
                );
                unsafe { VAULT_STATUS = text };
            }
            if let Some(detailed) = value.get("detailed").and_then(Value::as_array) {
                let lines = detailed
                    .iter()
                    .map(|peer| {
                        let pubkey = peer.get("pubkey").and_then(Value::as_str).unwrap_or("?");
                        let short: String = pubkey.chars().take(12).collect();
                        format!(
                            "{short}… @{} epoch={}",
                            peer.get("addr").and_then(Value::as_str).unwrap_or("-"),
                            peer.get("key_epoch").and_then(Value::as_u64).unwrap_or(0),
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                unsafe { PEERS_TEXT = lines };
            }
            if let Some(plugins) = value.get("plugins").and_then(Value::as_array) {
                let lines = plugins
                    .iter()
                    .map(|plugin| {
                        format!(
                            "{}|{}|{}",
                            plugin.get("id").and_then(Value::as_str).unwrap_or("?"),
                            plugin.get("kind").and_then(Value::as_str).unwrap_or("?"),
                            plugin.get("status").and_then(Value::as_str).unwrap_or("?"),
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                unsafe { PLUGINS_TEXT = lines };
            }
            if let Some(result) = value.get("result").and_then(Value::as_i64) {
                unsafe { PLUGIN_RESULT = format!("result={result}") };
            }
            if value.get("session_bytes").is_some() && value.get("sessions").is_some() {
                // 字节格式化统一走 chorus_proto::human_bytes（三端一致）
                let human = chorus_proto::human_bytes;
                let text = format!(
                    "存储: sessions={} · {} · live={} · exited={} · 数据目录 {}",
                    value.get("sessions").and_then(Value::as_u64).unwrap_or(0),
                    human(
                        value
                            .get("session_bytes")
                            .and_then(Value::as_u64)
                            .unwrap_or(0)
                    ),
                    value.get("live").and_then(Value::as_u64).unwrap_or(0),
                    value.get("exited").and_then(Value::as_u64).unwrap_or(0),
                    human(value.get("data_bytes").and_then(Value::as_u64).unwrap_or(0)),
                );
                unsafe { STORAGE_TEXT = text };
            }
            if value.get("doctor").is_some() && value.get("storage").is_some() {
                let text = serde_json::to_string_pretty(&value)
                    .unwrap_or_else(|_| "diagnostics: (序列化失败)".to_string());
                unsafe { DIAGNOSTICS_TEXT = text };
            }
            if let Some(results) = value.get("results").and_then(Value::as_array) {
                let mut text = String::new();
                if results.is_empty() {
                    text.push_str("（暂无成果 · 测试/构建/文档检查完成后自动汇总）");
                } else {
                    for item in results {
                        let ok = item.get("ok").and_then(Value::as_bool).unwrap_or(false);
                        let title = item.get("title").and_then(Value::as_str).unwrap_or("?");
                        text.push_str(if ok { "✓ " } else { "✗ " });
                        text.push_str(title);
                        text.push('\n');
                    }
                    let count = value
                        .get("command_count")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    text.push_str(&format!("命令 {count} 条 · 共 {} 项成果", results.len()));
                }
                unsafe { RESULTS_TEXT = text };
                let markdown = value
                    .get("markdown")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                unsafe { RESULTS_MARKDOWN = markdown };
            }
            if let Some(config) = value
                .get("config")
                .and_then(|c| c.get("entries"))
                .and_then(Value::as_array)
            {
                let effective: Vec<String> = value
                    .get("config")
                    .and_then(|c| c.get("effective"))
                    .and_then(Value::as_array)
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                let summary = if effective.is_empty() {
                    "全部默认".to_string()
                } else {
                    effective.join(" ")
                };
                let _ = config;
                unsafe { CONFIG_TEXT = format!("配置: {summary}") };

                if let Some(raw_config) = value.get("config") {
                    if let Ok(json) = serde_json::to_string(raw_config) {
                        unsafe { CONFIG_JSON = json };
                    }
                }
            }
            if let Some(endpoints) = value.get("endpoints") {
                let mut parts = Vec::new();
                for key in ["socket", "tcp", "http", "ws"] {
                    if let Some(item) = endpoints.get(key).and_then(Value::as_str) {
                        parts.push(format!("{key}={item}"));
                    }
                }
                let uptime = value.get("uptime_ms").and_then(Value::as_u64).map(|ms| {
                    let total = ms / 1000;
                    let (hours, minutes, seconds) = (total / 3600, (total % 3600) / 60, total % 60);
                    if hours > 0 {
                        format!("{hours}h{minutes:02}m")
                    } else if minutes > 0 {
                        format!("{minutes}m{seconds:02}s")
                    } else {
                        format!("{seconds}s")
                    }
                });
                let mut text = if parts.is_empty() {
                    String::new()
                } else {
                    format!("监听: {}", parts.join(" "))
                };
                if let Some(uptime) = uptime {
                    if !text.is_empty() {
                        text.push_str(" · ");
                    }
                    text.push_str(&format!("运行: {uptime}"));
                }
                if let Some(version) = value.get("version").and_then(Value::as_str) {
                    let proto = value.get("proto").and_then(Value::as_u64).unwrap_or(0);
                    if !text.is_empty() {
                        text.push_str(" · ");
                    }
                    text.push_str(&format!("daemon {version} (proto {proto})"));
                }
                unsafe { ENDPOINTS_TEXT = text };
            }
            if let Some(checks) = value.get("checks").and_then(Value::as_array) {
                let joined = checks
                    .iter()
                    .map(|check| {
                        format!(
                            "[{}] {} {}",
                            check.get("status").and_then(Value::as_str).unwrap_or("?"),
                            check.get("name").and_then(Value::as_str).unwrap_or("?"),
                            check.get("detail").and_then(Value::as_str).unwrap_or("")
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                unsafe { DOCTOR_TEXT = joined };
            }
            if let Some(names) = value.get("names").and_then(Value::as_array) {
                let joined = names
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("\n");
                unsafe { VAULT_NAMES = joined };
            }
            if let Some(session) = value.get("session").and_then(Value::as_str) {
                unsafe { LAST_SESSION = session.to_string() };
                if value.get("resumed_from").is_some() {
                    unsafe { PENDING_SELECT = session.to_string() };
                }
                send_list();
            }
            if value.get("ok").and_then(Value::as_bool) == Some(false) {
                if let Some(error) = value.get("error").and_then(Value::as_str) {
                    unsafe { LAST_ERROR = error.to_string() };
                }
            }
        }
        if channel == CTRL {
            if let Some(unified) = value.get("unified").and_then(Value::as_array) {
                // 全量响应（无 source 筛选）→ 更新本地缓存；随后按当前筛选立即重渲染
                let is_full = value
                    .get("audit_source")
                    .and_then(Value::as_str)
                    .map_or(true, str::is_empty);
                if is_full {
                    let all: Vec<(String, String, String)> = unified
                        .iter()
                        .filter_map(|entry| {
                            let source = entry.get("source")?.as_str()?.to_string();
                            let action = entry
                                .get("action")
                                .and_then(Value::as_str)
                                .unwrap_or("?")
                                .to_string();
                            let detail = entry
                                .get("detail")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            Some((source, action, detail))
                        })
                        .collect();
                    unsafe { AUDIT_ALL = all };
                }
                unsafe { render_audit_from_cache() };
            }
            if let Some(policy) = value.get("policy").and_then(Value::as_array) {
                let joined = policy
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("\n");
                unsafe { POLICY_TEXT = joined };
            }
        }
        if value.get("authenticated").and_then(Value::as_bool) == Some(true) && channel == CTRL {
            unsafe { AUTHED = true };
            send_list();
        }
        if channel == CTRL {
            if let Some(agents) = value.get("agents").and_then(Value::as_array) {
                let mut text = String::new();
                let mut list = Vec::new();
                for agent in agents {
                    let id = agent.get("id").and_then(Value::as_str).unwrap_or("?");
                    let program = agent
                        .get("program")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let installed = agent
                        .get("installed")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let version = agent
                        .get("version")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    text.push_str(&format!(
                        "{id}|{program}|{}\n",
                        if installed { version } else { "未安装" }
                    ));
                    list.push((id.to_string(), program.to_string(), installed));
                }
                unsafe {
                    AGENTS_TEXT = text;
                    AGENTS = list;
                }
            }
            if let Some(sessions) = value.get("sessions").and_then(Value::as_array) {
                let ids: Vec<String> = sessions
                    .iter()
                    .filter_map(|s| s.get("id").and_then(Value::as_str).map(str::to_string))
                    .collect();
                let rows_text = sessions
                    .iter()
                    .map(|row| {
                        let id = row.get("id").and_then(Value::as_str).unwrap_or("?");
                        let agent = row.get("agent").and_then(Value::as_str).unwrap_or("?");
                        let state = if row
                            .get("interrupted")
                            .and_then(Value::as_bool)
                            .unwrap_or(false)
                        {
                            "interrupted"
                        } else if row.get("exit_code").and_then(Value::as_i64).is_some() {
                            "exit"
                        } else {
                            "running"
                        };
                        let exit = row.get("exit_code").and_then(Value::as_i64);
                        let mut text = match (state, exit) {
                            ("exit", Some(code)) => format!("{id}|{agent}|exit={code}"),
                            _ => format!("{id}|{agent}|{state}"),
                        };
                        if let Some(count) = row.get("results_count").and_then(Value::as_u64) {
                            if count > 0 {
                                text.push_str(&format!("| ✓{count}"));
                            }
                        }
                        if row
                            .get("approval_pending")
                            .and_then(Value::as_bool)
                            .unwrap_or(false)
                        {
                            text.push_str("| 需审批");
                        }
                        // 历史会话（磁盘上的）：带 `历史` 标记，与 Web 的「历史」标签一致
                        if row
                            .get("historical")
                            .and_then(Value::as_bool)
                            .unwrap_or(false)
                        {
                            text.push_str("| 历史");
                        }
                        text
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                unsafe {
                    SESSION_COUNT = ids.len();
                    // 列表可能重排：优先用 CURRENT_ID 重新定位，避免下标与 id 失配
                    // （失配会把输入发到旧的 interrupted 会话，PTY 已不在）
                    if !CURRENT_ID.is_empty() {
                        if let Some(position) = ids.iter().position(|id| *id == CURRENT_ID) {
                            CURRENT = position;
                        }
                    }
                    SESSION_IDS = ids;
                    SESSIONS_TEXT = rows_text;
                }
                let pending = unsafe { PENDING_SELECT.clone() };
                if !pending.is_empty() {
                    if let Some(position) =
                        unsafe { SESSION_IDS.iter().position(|id| *id == pending) }
                    {
                        unsafe {
                            CURRENT = position;
                            CURRENT_ID = pending.clone();
                            REQUEST_EVENT = true;
                            PENDING_SELECT.clear();
                        }
                    }
                }
                let current = unsafe { CURRENT };
                let wanted = unsafe { CURRENT_ID.clone() };
                let resumed = if !wanted.is_empty() && current != usize::MAX {
                    unsafe { SESSION_IDS.iter().position(|id| *id == wanted) }
                } else {
                    let first = current != usize::MAX
                        && current < unsafe { SESSION_COUNT }
                        && unsafe { CURRENT_ID.is_empty() };
                    if first {
                        Some(current)
                    } else {
                        None
                    }
                };
                match resumed {
                    Some(position) if position != usize::MAX => unsafe {
                        if position != CURRENT {
                            OUTPUT.clear();
                            EVENT_COUNT = 0;
                        }
                        CURRENT = position;
                        CURRENT_ID = SESSION_IDS[position].clone();
                        REQUEST_EVENT = true;
                    },
                    _ => unsafe {
                        if (current == usize::MAX || current >= SESSION_COUNT) && SESSION_COUNT > 0
                        {
                            CURRENT = 0;
                            CURRENT_ID = SESSION_IDS[0].clone();
                            REQUEST_EVENT = true;
                        }
                    },
                }
            }
        }
        // 订阅回复里的 replay 依旧是 JSON（控制面），实时事件走二进制 v1 帧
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

    /// JS 收到二进制 WS 消息（chorus-proto v1 帧）后调用。
    #[no_mangle]
    pub extern "C" fn on_ws_binary(ptr: *const u8, len: usize) {
        let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
        let Ok((record, _)) = chorus_proto::decode_record(bytes) else {
            return;
        };
        match &record.event {
            chorus_proto::Event::PtyChunk { data, .. } => unsafe {
                OUTPUT.push_str(&String::from_utf8_lossy(data));
                EVENT_COUNT += 1;
                if js_now_ms().saturating_sub(RESULTS_REFRESH_AT) >= 500 {
                    RESULTS_REFRESH_AT = js_now_ms();
                    results_refresh();
                }
            },
            chorus_proto::Event::SessionResized { rows, cols, .. } => {
                unsafe { SIZE_TEXT = format!("{rows}×{cols}") };
            }
            chorus_proto::Event::ApprovalRequested { reason, detail, .. } => {
                unsafe {
                    APPROVAL_TEXT = if detail.is_empty() {
                        format!("需审批: {reason}")
                    } else {
                        format!("需审批: {reason} · {detail}")
                    }
                };
            }
            chorus_proto::Event::LogTruncated {
                dropped_through_seq,
                ..
            } => unsafe {
                // 与 TUI 同一句提示（跨端一致）。
                TRUNCATED_TEXT = format!("历史日志已压缩（丢弃到 seq {dropped_through_seq}）");
            },
            chorus_proto::Event::ApprovalResolved { .. } => unsafe {
                APPROVAL_TEXT.clear();
                POLICY_TEXT.clear();
                STORAGE_TEXT.clear();
                DOCTOR_TEXT.clear();
                ENDPOINTS_TEXT.clear();
                CONFIG_TEXT.clear();
                RESULTS_TEXT.clear();
                RESULTS_MARKDOWN.clear();
                CONFIG_JSON.clear();
                DIAGNOSTICS_TEXT.clear();
                AUDIT_TEXT.clear();
                AUDIT_SOURCE.clear();
                AUDIT_SINCE_AGO_MS = 0;
                EVENT_COUNT += 1;
                if js_now_ms().saturating_sub(RESULTS_REFRESH_AT) >= 500 {
                    RESULTS_REFRESH_AT = js_now_ms();
                    results_refresh();
                }
            },
            _ => {}
        }
    }

    fn current_session_id() -> Option<String> {
        let ids = unsafe { SESSION_IDS.clone() };
        let current_id = unsafe { CURRENT_ID.clone() };
        // CURRENT_ID 是权威来源（显式选择过的会话）；只要它还在列表里就用它，
        // 避免列表重排后下标漂移把输入发到别的会话。
        if !current_id.is_empty() && ids.iter().any(|id| *id == current_id) {
            return Some(current_id);
        }
        let index = unsafe { CURRENT };
        if let Some(id) = ids.get(index) {
            return Some(id.clone());
        }
        if !current_id.is_empty() {
            return Some(current_id);
        }
        let last = unsafe { LAST_SESSION.clone() };
        if !last.is_empty() {
            return Some(last);
        }
        // 尚未显式选择会话时，退回列表第一个，保证成果面板/导出等只读能力可用
        ids.first().cloned()
    }

    fn send_hello(channel: i32) {
        // frames=true：事件流用 chorus-proto 的二进制 v1 帧（与原生传输共用编解码）
        let hello =
            json!({"cmd":"hello","token": unsafe { TOKEN.clone() }, "frames": true}).to_string();
        send(&hello, channel);
    }

    fn append_chunk(record: &Value) {
        if let Some(requested) = record.pointer("/event/ApprovalRequested") {
            let reason = requested
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("审批请求");
            let detail = requested
                .get("detail")
                .and_then(Value::as_str)
                .unwrap_or_default();
            unsafe {
                APPROVAL_TEXT = if detail.is_empty() {
                    format!("需审批: {reason}")
                } else {
                    format!("需审批: {reason} · {detail}")
                }
            };
            return;
        }
        if record.pointer("/event/ApprovalResolved").is_some() {
            unsafe { APPROVAL_TEXT.clear() };
            return;
        }
        let Some(data) = record
            .pointer("/event/PtyChunk/data")
            .and_then(Value::as_array)
        else {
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
}

/// 解析一帧 `chorus-proto` 二进制事件并返回 PTY 输出字节（原生目标测试用）。
pub fn decode_chunk_bytes(frame: &[u8]) -> Option<Vec<u8>> {
    let (record, _) = chorus_proto::decode_record(frame).ok()?;
    match record.event {
        chorus_proto::Event::PtyChunk { data, .. } => Some(data.into_vec()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_pty_chunk_frame() {
        let record = chorus_proto::EventRecord {
            seq: 1,
            ts_ms: 0,
            event: chorus_proto::Event::PtyChunk {
                seq: 1,
                data: serde_bytes::ByteBuf::from(b"hello-frame".to_vec()),
            },
        };
        let mut frame = Vec::new();
        chorus_proto::encode_record(&record, &mut frame).expect("encode");
        let chunk = decode_chunk_bytes(&frame).expect("decode");
        assert_eq!(chunk, b"hello-frame");
    }
}
