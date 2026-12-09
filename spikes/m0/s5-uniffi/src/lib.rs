//! S5：uniffi 绑定冒烟——验证「Rust 内核 → Swift/Kotlin 薄壳」的接口生成链路。
//!
//! 只暴露最小 API：协议版本与一个 Record，证明：
//! 1. Rust 函数/结构体可被 uniffi 导出；
//! 2. 可生成 Swift 与 Kotlin 绑定；
//! 3. 生成的 Swift 文件能被 swiftc 解析。

uniffi::setup_scaffolding!();

use chorus_proto::PROTO_MAJOR;

/// 会话摘要（跨语言 Record）。
#[derive(Debug, Clone, uniffi::Record)]
pub struct SessionInfo {
    /// 会话 ULID。
    pub id: String,
    /// 承载 Host。
    pub host: String,
    /// agent 适配器标识。
    pub agent: String,
}

/// 协议主版本，供客户端做握手校验。
#[uniffi::export]
pub fn proto_major() -> u16 {
    PROTO_MAJOR
}

/// 构造会话摘要（验证 String 参数与 Record 返回值跨语言传递）。
#[uniffi::export]
pub fn describe_session(id: String, host: String, agent: String) -> SessionInfo {
    SessionInfo { id, host, agent }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proto_major_matches_crate() {
        assert_eq!(proto_major(), 1);
    }

    #[test]
    fn describe_session_roundtrip() {
        let s = describe_session("01J".into(), "host-a".into(), "claude-code".into());
        assert_eq!(s.id, "01J");
        assert_eq!(s.host, "host-a");
        assert_eq!(s.agent, "claude-code");
    }
}
