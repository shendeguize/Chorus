//! S6：浏览器端 WASM 复用协议层的最小验证。
//!
//! 导出 C ABI：把一条 `EventRecord` 编码为帧、再解码回来，验证同一份
//! `chorus-proto` 代码在 wasm32 下的序列化语义与原生一致。

use chorus_proto::{Event, EventRecord, decode_record, encode_record};
use serde_bytes::ByteBuf;

static mut BUF: [u8; 8192] = [0; 8192];

/// 缓冲区指针。
#[no_mangle]
pub extern "C" fn buffer_ptr() -> *const u8 {
    std::ptr::addr_of!(BUF) as *const u8
}

/// 缓冲区容量。
#[no_mangle]
pub extern "C" fn buffer_capacity() -> usize {
    unsafe { std::ptr::addr_of!(BUF).cast::<[u8; 8192]>().read().len() }
}

/// 协议主版本号（验证与原生一致）。
#[no_mangle]
pub extern "C" fn proto_major() -> u32 {
    chorus_proto::PROTO_MAJOR as u32
}

/// 编码一条示例事件，返回帧长度。
#[no_mangle]
pub extern "C" fn encode_sample(seq: u64) -> usize {
    let record = EventRecord {
        seq,
        ts_ms: 1_700_000_000_000 + seq,
        event: Event::PtyChunk {
            seq,
            data: ByteBuf::from(b"hello-from-wasm".to_vec()),
        },
    };
    let mut frame = Vec::new();
    if encode_record(&record, &mut frame).is_err() {
        return 0;
    }
    let buf = unsafe { &mut *std::ptr::addr_of_mut!(BUF) };
    let len = frame.len().min(buf.len());
    buf[..len].copy_from_slice(&frame[..len]);
    len
}

/// 解码缓冲区前 `len` 字节，校验序号与 payload 是否一致。
#[no_mangle]
pub extern "C" fn decode_ok(len: usize) -> i32 {
    let buf = unsafe { &*std::ptr::addr_of!(BUF) };
    if len == 0 || len > buf.len() {
        return 0;
    }
    match decode_record(&buf[..len]) {
        Ok((record, used)) => {
            let data_ok = matches!(&record.event,
                Event::PtyChunk { data, .. } if data.as_ref() == b"hello-from-wasm");
            if used == len && data_ok && record.seq > 0 {
                1
            } else {
                0
            }
        }
        Err(_) => 0,
    }
}
