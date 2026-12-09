//! uniffi 导出给 iOS/Android 薄壳的内核 API
//!
//! 当前为骨架，接口将在 M1 按 ADR-0003 / ADR-0006 落地。

/// crate 版本（编译期注入）。
pub const CRATE_VERSION: &str = env!("CARGO_PKG_VERSION");
