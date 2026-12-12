//! Chorus 内核：事件日志与会话管理。
//!
//! - [`EventLog`]：append-only 事件日志（每会话一个分段文件，CBOR 帧），支持断点续传与截断容忍；
//! - [`SessionManager`]：启动 PTY 会话、把输出转成事件、广播给订阅者、回收进程树。
//!
//! 设计依据：ADR-0006（daemon 权威的五层模型）、ADR-0009（事件日志 + 快照）、ADR-0020（进程树回收）。

#![forbid(unsafe_code)]

pub mod acp;
pub mod audit;
pub mod log;
pub mod prompt;
pub mod report;
pub mod session;

pub use log::{EventLog, LogError};
pub use session::{CoreError, SessionInfo, SessionManager, StorageStats};
