//! 插件宿主：能力清单（capability manifest）、native 注册表与 WASM 沙箱。
//!
//! 设计依据 ADR-0008：第三方插件跑 WASM，**默认拒绝**——只有清单里声明、且宿主实现的能力
//! 才会注入为 import；缺失 import 时实例化直接失败。native 插件只给官方签名包（编译进发行版）。

#![forbid(unsafe_code)]

pub mod manifest;
pub mod native;
pub mod signature;
pub mod wasm;

pub use manifest::{Capability, Manifest, PluginKind};
pub use native::{NativePlugin, NativeRegistry};
pub use wasm::{WasmLimits, WasmPlugin};

/// 插件层错误。
#[derive(Debug, thiserror::Error)]
pub enum PluginError {
    /// 清单不合法。
    #[error("invalid manifest: {0}")]
    Manifest(String),
    /// 插件类型与加载方式不匹配（例如把 wasm 当 native）。
    #[error("plugin kind mismatch: expected {expected}, got {actual:?}")]
    KindMismatch {
        /// 期望的类型。
        expected: &'static str,
        /// 实际类型。
        actual: PluginKind,
    },
    /// 插件请求了清单未声明（或宿主未实现）的能力。
    #[error("capability denied: {0}")]
    Denied(String),
    /// WASM 编译/实例化/执行失败。
    #[error("wasm error: {0}")]
    Wasm(String),
    /// 找不到插件。
    #[error("plugin not found: {0}")]
    NotFound(String),
    /// 插件调用失败。
    #[error("plugin call failed: {0}")]
    Call(String),
    /// 签名缺失或不合法。
    #[error("signature error: {0}")]
    Signature(String),
}
