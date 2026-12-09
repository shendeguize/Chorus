//! 插件宿主：native 注册表 + WASM 运行时与能力清单
//!
//! 当前为骨架，接口将在 M1 按 ADR-0003 / ADR-0006 落地。

/// crate 版本（编译期注入）。
pub const CRATE_VERSION: &str = env!("CARGO_PKG_VERSION");
