//! Chorus daemon：本地控制面（Unix socket + NDJSON 命令），管理 PTY 会话与事件日志。
//!
//! 用法：`chorus-daemon --socket <path> --data-dir <dir>`
//! 启动后向 stdout 打印 `READY <socket>`，供客户端/测试等待。
//!
//! 协议（每行一个 JSON 对象）：
//! - `{"cmd":"ping"}` → `{"ok":true}`
//! - `{"cmd":"create","program":"sh","args":["-c","..."],"agent":"...","workspace":"..."}` → `{"ok":true,"session":"..."}`
//! - `{"cmd":"subscribe","session":"...","from":0}` → `{"ok":true,"replay":[...]}`，随后持续推送 `{"type":"event","record":{...}}`
//! - `{"cmd":"input","session":"...","data":"..."}` / `{"cmd":"resize",...}` / `{"cmd":"kill",...}` / `{"cmd":"list"}`

#![forbid(unsafe_code)]

#[cfg(unix)]
mod auth;
#[cfg(unix)]
mod plugins;
#[cfg(unix)]
mod secrets;
#[cfg(unix)]
mod server;
#[cfg(unix)]
mod web;

#[cfg(unix)]
fn main() {
    if let Err(err) = server::run() {
        eprintln!("chorus-daemon failed: {err}");
        std::process::exit(1);
    }
}

#[cfg(not(unix))]
fn main() {
    eprintln!("chorus-daemon: 当前平台尚未实现（Windows 需 Job Object，见 ADR-0020）");
    std::process::exit(2);
}
