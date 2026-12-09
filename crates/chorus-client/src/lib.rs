//! Chorus daemon 客户端：NDJSON over Unix socket。
//!
//! 控制命令与事件订阅使用**两条连接**，避免事件流阻塞命令响应；
//! 订阅返回（历史回放，实时事件通道），与 daemon 的语义一致。

#![forbid(unsafe_code)]

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::{DaemonClient, SessionRow};

#[cfg(not(unix))]
mod stub;
#[cfg(not(unix))]
pub use stub::{DaemonClient, SessionRow};
