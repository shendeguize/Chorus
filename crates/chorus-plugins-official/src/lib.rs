//! 官方插件集（骨架）。
//!
//! 当前实现 agent 适配器的**探测与启动规格**；模型 provider、通知、看板等插件在 M2 落地。
//! 设计依据：ADR-0005（不自研 agent，只做外部接入）、ADR-0008（插件双层）。

#![forbid(unsafe_code)]

pub mod agents;

pub use agents::{
    AgentAdapter, ClaudeAcp, ClaudeCode, Codex, CursorCli, Detection, GeminiCli, Goose, OpenCode,
    catalog, detect_program, merged_path, resolve_program,
};
