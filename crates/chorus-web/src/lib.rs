//! Web 壳（浏览器端）。
//!
//! **实际实现在两处，不在本 crate**：
//! - `crates/chorus-daemon/web/index.html` —— 由 daemon 用 `--http` 直接托管的
//!   Web 壳（连接 / 会话 / 输出搜索 / 审批 / 成果导出），约 1200 行原生 JS。
//! - `crates/chorus-wasm` —— 浏览器内直接跑内核的 WASM 版本，配套
//!   `crates/chorus-wasm/www/index.html`。
//!
//! 本 crate 只保留版本常量。原先的注释写「当前为骨架，接口将在 M1 落地」，
//! 那是 M1 之前的状态，早已过时，会让人误以为 Web 端还没做。

/// crate 版本（编译期注入）。
pub const CRATE_VERSION: &str = env!("CARGO_PKG_VERSION");
