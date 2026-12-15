//! Chorus Wire Protocol v1：事件类型与帧编解码（ADR-0018）。
//!
//! 帧格式：`[magic:u8][len:u32 BE][CBOR payload]`。
//! - `magic` 固定为 [`FRAME_MAGIC`]，用于在解码早期拒绝错位数据；
//! - `len` 为 payload 字节数，上限 [`MAX_FRAME_LEN`]；
//! - payload 为 [`Event`] 的 CBOR 编码。
//!
//! 当前实现覆盖 M1 所需的本地事件流；网络与插件 ABI 在后续版本追加。

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use serde_bytes::ByteBuf;

/// 协议主版本；破坏性变更时 +1，并在 `/v{major}/` 路径上并行提供。
pub const PROTO_MAJOR: u16 = 1;

/// 帧魔数，避免把任意字节流误判为事件流。
pub const FRAME_MAGIC: u8 = 0xC1;

/// 单帧 payload 上限（8 MiB）；超过视为异常并拒绝。
pub const MAX_FRAME_LEN: usize = 8 * 1024 * 1024;

/// 帧头长度：1 字节 magic + 4 字节大端长度。
pub const FRAME_HEADER_LEN: usize = 5;

/// 一个 agent 会话中发生的不可变事实。
///
/// 事件是 Append-only 的：只能追加、不能修改；客户端据此重建状态（ADR-0009）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Event {
    /// 会话创建。
    SessionCreated {
        /// 会话 ULID。
        session: String,
        /// 承载会话的 Host。
        host: String,
        /// 工作区路径。
        workspace: String,
    },
    /// agent 进程已启动。
    AgentSpawned {
        /// 会话 ULID。
        session: String,
        /// agent 适配器标识（如 `claude-code`）。
        agent: String,
        /// 子进程 pid。
        pid: u32,
    },
    /// PTY 输出分片（按到达顺序拼接即完整输出）。
    PtyChunk {
        /// 会话内自增序号（从 1 开始，单调无空洞）。
        seq: u64,
        /// 原始字节。
        data: ByteBuf,
    },
    /// agent 发起工具调用。
    ToolCall {
        /// 会话 ULID。
        session: String,
        /// 工具名。
        tool: String,
        /// 参数（CBOR/JSON 原始字节，由适配器解释）。
        args: ByteBuf,
    },
    /// 需要人工审批。
    ApprovalRequested {
        /// 会话 ULID。
        session: String,
        /// 原因摘要。
        reason: String,
        /// 触发审批的上下文（命令/输出片段），旧日志缺省为空。
        #[serde(default)]
        detail: String,
    },
    /// 审批已有结论。
    ApprovalResolved {
        /// 会话 ULID。
        session: String,
        /// 是否批准。
        approved: bool,
    },
    /// 工作区文件发生变化。
    FileChanged {
        /// 会话 ULID。
        session: String,
        /// 相对路径。
        path: String,
        /// 新增行数。
        additions: u32,
        /// 删除行数。
        deletions: u32,
    },
    /// 会话结束。
    SessionExited {
        /// 会话 ULID。
        session: String,
        /// 进程退出码。
        code: i32,
    },
    /// 会话终端尺寸变化。
    SessionResized {
        /// 会话 ULID。
        session: String,
        /// 行数。
        rows: u16,
        /// 列数。
        cols: u16,
    },
    /// 会话被中断：daemon 重启/崩溃后发现的未正常结束会话。
    SessionInterrupted {
        /// 会话 ULID。
        session: String,
        /// 中断原因（如 `daemon-restarted`）。
        reason: String,
    },
    /// 日志已压缩：早于等于 `dropped_through_seq` 的事件被删除（只保留尾部）。
    ///
    /// 客户端看到该事件应视为「历史不完整」，按需重新拉取状态；
    /// 其 `seq` 取被丢弃的最后一条的序号，保证回放序号单调。
    LogTruncated {
        /// 会话 ULID。
        session: String,
        /// 被丢弃事件的最后序号。
        dropped_through_seq: u64,
        /// 压缩后保留的字节数。
        kept_bytes: u64,
    },
}

impl Event {
    /// 去掉 PTY 负载（大日志仅需元信息回放时使用，避免 JSON 行过大）。
    pub fn strip_payload(&mut self) {
        if let Event::PtyChunk { data, .. } = self {
            *data = serde_bytes::ByteBuf::new();
        }
    }

    /// 事件所属会话（`PtyChunk` 不携带 session，由所在会话流决定）。
    pub fn session(&self) -> Option<&str> {
        match self {
            Event::SessionCreated { session, .. }
            | Event::AgentSpawned { session, .. }
            | Event::ToolCall { session, .. }
            | Event::ApprovalRequested { session, .. }
            | Event::ApprovalResolved { session, .. }
            | Event::FileChanged { session, .. }
            | Event::SessionExited { session, .. }
            | Event::SessionResized { session, .. }
            | Event::SessionInterrupted { session, .. }
            | Event::LogTruncated { session, .. } => Some(session),
            Event::PtyChunk { .. } => None,
        }
    }
}

/// 事件日志记录：给事件加上全局单调序号与时间戳。
///
/// 日志层（`chorus-core`）写入的就是这个结构；客户端用 `seq` 做断点续传（ADR-0009）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventRecord {
    /// 会话内单调递增序号（从 1 开始，无空洞）。
    pub seq: u64,
    /// Unix 毫秒时间戳。
    pub ts_ms: u64,
    /// 事件本体。
    pub event: Event,
}

/// 帧编解码错误。
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum FrameError {
    /// magic 不匹配。
    #[error("bad frame magic: got 0x{0:02x}, want 0x{1:02x}")]
    BadMagic(u8, u8),
    /// 帧头不完整（流式解码时常见，调用方应等待更多字节）。
    #[error("truncated header: need {need} bytes, have {have}")]
    TruncatedHeader {
        /// 需要的字节数。
        need: usize,
        /// 实际可用字节数。
        have: usize,
    },
    /// payload 不完整。
    #[error("truncated payload: need {need} bytes, have {have}")]
    TruncatedPayload {
        /// 需要的字节数。
        need: usize,
        /// 实际可用字节数。
        have: usize,
    },
    /// payload 超过上限。
    #[error("frame too large: {len} > {max}")]
    TooLarge {
        /// 声明的长度。
        len: usize,
        /// 允许的上限。
        max: usize,
    },
    /// CBOR 解码失败。
    #[error("cbor decode failed: {0}")]
    Decode(String),
}

/// 把事件编码为一帧并追加到 `out`，返回写入的字节数。
pub fn encode_frame(event: &Event, out: &mut Vec<u8>) -> Result<usize, FrameError> {
    encode_payload(event, out)
}

/// 把带序号的记录编码为一帧并追加到 `out`，返回写入的字节数。
pub fn encode_record(record: &EventRecord, out: &mut Vec<u8>) -> Result<usize, FrameError> {
    encode_payload(record, out)
}

fn encode_payload<T: Serialize>(value: &T, out: &mut Vec<u8>) -> Result<usize, FrameError> {
    let mut payload = Vec::new();
    ciborium::into_writer(value, &mut payload).map_err(|e| FrameError::Decode(e.to_string()))?;
    if payload.len() > MAX_FRAME_LEN {
        return Err(FrameError::TooLarge {
            len: payload.len(),
            max: MAX_FRAME_LEN,
        });
    }
    out.push(FRAME_MAGIC);
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(&payload);
    Ok(FRAME_HEADER_LEN + payload.len())
}

/// 从 `buf` 解码一帧记录，返回 `(记录, 消耗字节数)`。
pub fn decode_record(buf: &[u8]) -> Result<(EventRecord, usize), FrameError> {
    let (payload, used) = split_frame(buf)?;
    let record: EventRecord =
        ciborium::from_reader(payload).map_err(|e| FrameError::Decode(e.to_string()))?;
    Ok((record, used))
}

/// 解码整个缓冲区中的全部记录。
pub fn decode_all_records(mut buf: &[u8]) -> Result<Vec<EventRecord>, FrameError> {
    let mut records = Vec::new();
    while !buf.is_empty() {
        let (record, used) = decode_record(buf)?;
        records.push(record);
        buf = &buf[used..];
    }
    Ok(records)
}

fn split_frame(buf: &[u8]) -> Result<(&[u8], usize), FrameError> {
    if buf.len() < FRAME_HEADER_LEN {
        return Err(FrameError::TruncatedHeader {
            need: FRAME_HEADER_LEN,
            have: buf.len(),
        });
    }
    if buf[0] != FRAME_MAGIC {
        return Err(FrameError::BadMagic(buf[0], FRAME_MAGIC));
    }
    let len = u32::from_be_bytes([buf[1], buf[2], buf[3], buf[4]]) as usize;
    if len > MAX_FRAME_LEN {
        return Err(FrameError::TooLarge {
            len,
            max: MAX_FRAME_LEN,
        });
    }
    let available = buf.len() - FRAME_HEADER_LEN;
    if available < len {
        return Err(FrameError::TruncatedPayload {
            need: len,
            have: available,
        });
    }
    Ok((
        &buf[FRAME_HEADER_LEN..FRAME_HEADER_LEN + len],
        FRAME_HEADER_LEN + len,
    ))
}

/// 从 `buf` 解码一帧，返回 `(事件, 消耗字节数)`；数据不完整时返回错误。
pub fn decode_frame(buf: &[u8]) -> Result<(Event, usize), FrameError> {
    let (payload, used) = split_frame(buf)?;
    let event: Event =
        ciborium::from_reader(payload).map_err(|e| FrameError::Decode(e.to_string()))?;
    Ok((event, used))
}

/// 解码整段缓冲区中的全部事件；末尾残缺帧会报错（调用方可保留剩余字节重试）。
pub fn decode_all(mut buf: &[u8]) -> Result<Vec<Event>, FrameError> {
    let mut events = Vec::new();
    while !buf.is_empty() {
        let (event, used) = decode_frame(buf)?;
        events.push(event);
        buf = &buf[used..];
    }
    Ok(events)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_events() -> Vec<Event> {
        vec![
            Event::SessionCreated {
                session: "01JTEST".into(),
                host: "host-a".into(),
                workspace: "/repo".into(),
            },
            Event::AgentSpawned {
                session: "01JTEST".into(),
                agent: "claude-code".into(),
                pid: 4242,
            },
            Event::PtyChunk {
                seq: 1,
                data: ByteBuf::from(vec![b'a'; 1024]),
            },
            Event::ToolCall {
                session: "01JTEST".into(),
                tool: "edit".into(),
                args: ByteBuf::from(b"{\"path\":\"a.rs\"}".to_vec()),
            },
            Event::ApprovalRequested {
                session: "01JTEST".into(),
                reason: "write outside workspace".into(),
                detail: "rm -rf /tmp/x".into(),
            },
            Event::ApprovalResolved {
                session: "01JTEST".into(),
                approved: true,
            },
            Event::FileChanged {
                session: "01JTEST".into(),
                path: "src/main.rs".into(),
                additions: 3,
                deletions: 1,
            },
            Event::SessionExited {
                session: "01JTEST".into(),
                code: 0,
            },
        ]
    }

    #[test]
    fn strip_payload_clears_pty_chunk_data() {
        let mut event = Event::PtyChunk {
            seq: 7,
            data: ByteBuf::from(b"payload".to_vec()),
        };
        event.strip_payload();
        match event {
            Event::PtyChunk { seq, data } => {
                assert_eq!(seq, 7);
                assert!(data.is_empty(), "meta 回放不应携带 PTY 负载");
            }
            other => panic!("事件类型不应改变: {other:?}"),
        }
    }

    #[test]
    fn roundtrip_all_variants() {
        let mut buf = Vec::new();
        for ev in sample_events() {
            let before = buf.len();
            let n = encode_frame(&ev, &mut buf).unwrap();
            assert_eq!(n, buf.len() - before);
        }
        let decoded = decode_all(&buf).unwrap();
        assert_eq!(decoded, sample_events());
    }

    #[test]
    fn stream_partial_frame_is_reported_not_lost() {
        let mut buf = Vec::new();
        encode_frame(
            &Event::PtyChunk {
                seq: 7,
                data: ByteBuf::from(b"hello".to_vec()),
            },
            &mut buf,
        )
        .unwrap();
        // 只给前 3 个字节：应报缺头
        assert!(matches!(
            decode_frame(&buf[..3]),
            Err(FrameError::TruncatedHeader { .. })
        ));
        // 给头 + 半个 payload：应报缺 payload
        let cut = FRAME_HEADER_LEN + 2;
        assert!(matches!(
            decode_frame(&buf[..cut]),
            Err(FrameError::TruncatedPayload { .. })
        ));
        // 完整帧可解
        let (ev, used) = decode_frame(&buf).unwrap();
        assert_eq!(used, buf.len());
        assert!(matches!(ev, Event::PtyChunk { seq: 7, .. }));
    }

    #[test]
    fn rejects_bad_magic_and_oversize() {
        let mut buf = Vec::new();
        encode_frame(
            &Event::SessionExited {
                session: "s".into(),
                code: 1,
            },
            &mut buf,
        )
        .unwrap();
        let mut bad = buf.clone();
        bad[0] = 0x00;
        assert!(matches!(decode_frame(&bad), Err(FrameError::BadMagic(..))));

        let mut huge = vec![FRAME_MAGIC];
        huge.extend_from_slice(&(u32::MAX).to_be_bytes());
        assert!(matches!(
            decode_frame(&huge),
            Err(FrameError::TooLarge { .. })
        ));
    }

    #[test]
    fn record_roundtrip_with_sequence() {
        let mut buf = Vec::new();
        for seq in 1..=3u64 {
            let rec = EventRecord {
                seq,
                ts_ms: 1_700_000_000_000 + seq,
                event: Event::PtyChunk {
                    seq,
                    data: ByteBuf::from(vec![b'z'; 32]),
                },
            };
            let before = buf.len();
            let n = encode_record(&rec, &mut buf).unwrap();
            assert_eq!(n, buf.len() - before);
        }
        let records = decode_all_records(&buf).unwrap();
        assert_eq!(records.len(), 3);
        assert_eq!(records[2].seq, 3);
        assert_eq!(records[2].ts_ms, 1_700_000_000_003);
    }

    #[test]
    fn random_garbage_never_panics() {
        let mut seed: u64 = 0xDEAD_BEEF;
        for _ in 0..1000 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let len = (seed as usize) % 64;
            let mut junk = Vec::with_capacity(len);
            for _ in 0..len {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                junk.push((seed >> 24) as u8);
            }
            let _ = decode_frame(&junk);
            let _ = decode_all(&junk);
        }
    }
}

// ---- 跨端共享的纯格式化函数 ----
//
// 放在 proto 而不是 core：core 依赖 chorus-host → serial2，无法编译到 wasm 目标；
// 而 wasm 壳也要显示同样的字节数与相对时间。proto 的依赖只有 serde/ciborium，干净。

/// 相对时间文案（**统一入口**）：`12s` / `5m` / `3h` / `2d`。
///
/// 这个函数曾在 desktop 与 tui 各有一份**逐字相同**的实现。
/// 眼下没分叉，但和字节格式化（v0.9.101）是同一类风险：
/// 只要未来某次只改一边，两端就会显示不同的「多久以前」。
pub fn age_label(created_ms: u64) -> String {
    if created_ms == 0 {
        return String::new();
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    if now <= created_ms {
        return "now".to_string();
    }
    let secs = (now - created_ms) / 1000;
    match secs {
        0..=59 => format!("{secs}s"),
        60..=3599 => format!("{}m", secs / 60),
        3600..=86399 => format!("{}h", secs / 3600),
        _ => format!("{}d", secs / 86400),
    }
}

/// 字节数 → 人类可读（**统一入口**）。
///
/// 这个量曾在三处各实现一遍，单位与上限都不同：
/// - desktop: `KB/MB/GB`（十进制单位名）
/// - tui:     `KiB/MiB`，**只到 MiB** —— 20 GB 显示成 `20480.0 MiB`
/// - wasm:    同 tui
///
/// 统一后：二进制单位（KiB/MiB/GiB/TiB），四种量级都覆盖，三端显示一致。
pub fn human_bytes(bytes: u64) -> String {
    const K: f64 = 1024.0;
    let b = bytes as f64;
    if b >= K * K * K * K {
        format!("{:.1} TiB", b / (K * K * K * K))
    } else if b >= K * K * K {
        format!("{:.1} GiB", b / (K * K * K))
    } else if b >= K * K {
        format!("{:.1} MiB", b / (K * K))
    } else if b >= K {
        format!("{:.1} KiB", b / K)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod formatter_tests {
    /// 字节格式化必须覆盖全部量级（此前 tui/wasm 只到 MiB，20 GB 显示成 20480.0 MiB）。
    #[test]
    fn human_bytes_covers_all_magnitudes() {
        assert_eq!(super::human_bytes(512), "512 B");
        assert_eq!(super::human_bytes(1536), "1.5 KiB");
        assert_eq!(super::human_bytes(2 * 1024 * 1024), "2.0 MiB");
        assert_eq!(super::human_bytes(5 * 1024 * 1024 * 1024), "5.0 GiB");
        assert_eq!(super::human_bytes(3 * 1024u64.pow(4)), "3.0 TiB");
        assert_eq!(super::human_bytes(20 * 1024 * 1024 * 1024), "20.0 GiB");
    }

    /// 相对时间文案三端共用，行为必须稳定。
    #[test]
    fn age_label_behaviour() {
        assert_eq!(super::age_label(0), "");
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        assert_eq!(super::age_label(now + 60_000), "now");
        assert_eq!(super::age_label(now - 3 * 60 * 1000), "3m");
        assert_eq!(super::age_label(now - 2 * 3600 * 1000), "2h");
        assert_eq!(super::age_label(now - 2 * 24 * 3600 * 1000), "2d");
    }
}
