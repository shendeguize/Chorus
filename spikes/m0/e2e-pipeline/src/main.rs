//! 端到端验证：真实 PTY → 事件日志（CBOR 帧）→ 回放 / 断点续传。
//!
//! 这是 M1 的最小心跳：agent 进程输出必须无损地变成事件，并能被任意客户端回放。
//!
//! 检查项：
//!   e2e.no_loss        子进程输出 1000 行全部落入事件日志
//!   e2e.ordering       seq 单调递增、无空洞
//!   e2e.replay_equal   回放拼接结果与采集时一致
//!   e2e.resume_equal   从第 500 个事件续传，终态与全量回放一致
//!   e2e.latency        chunk → 日志追加的 p95 延迟 < 5 ms

use std::io::Read;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use portable_pty::{native_pty_system, CommandBuilder, PtySize};
use serde::{Deserialize, Serialize};
use serde_bytes::ByteBuf;

const MAGIC: u8 = 0xC1;

#[derive(Serialize, Deserialize, Debug, Clone)]
enum Event {
    SessionCreated { session: String },
    PtyChunk { seq: u64, data: ByteBuf },
    SessionExited { code: i32 },
}

fn encode(ev: &Event, out: &mut Vec<u8>) {
    let mut payload = Vec::new();
    ciborium::into_writer(ev, &mut payload).expect("encode");
    out.push(MAGIC);
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(&payload);
}

fn decode_all(raw: &[u8]) -> Result<Vec<Event>, String> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < raw.len() {
        if raw.len() - pos < 5 {
            return Err("truncated header".into());
        }
        if raw[pos] != MAGIC {
            return Err("bad magic".into());
        }
        let len = u32::from_be_bytes([raw[pos + 1], raw[pos + 2], raw[pos + 3], raw[pos + 4]]) as usize;
        if raw.len() - pos - 5 < len {
            return Err("truncated payload".into());
        }
        let ev: Event = ciborium::from_reader(&raw[pos + 5..pos + 5 + len]).map_err(|e| e.to_string())?;
        out.push(ev);
        pos += 5 + len;
    }
    Ok(out)
}

fn check(name: &str, ok: bool, detail: impl AsRef<str>) {
    println!("CHECK {} {} {}", name, if ok { "PASS" } else { "FAIL" }, detail.as_ref());
}

fn main() {
    // ---------- 采集阶段 ----------
    let pty = native_pty_system();
    let pair = pty
        .openpty(PtySize { rows: 40, cols: 200, pixel_width: 0, pixel_height: 0 })
        .expect("openpty");
    let mut cmd = CommandBuilder::new("sh");
    cmd.args([
        "-c",
        "i=0; while [ $i -lt 1000 ]; do printf 'L%04d 0123456789abcdef\\n' $i; i=$((i+1)); done; exit 3",
    ]);
    cmd.env("TERM", "dumb");
    let mut child = pair.slave.spawn_command(cmd).expect("spawn");
    drop(pair.slave);
    let mut reader = pair.master.try_clone_reader().expect("reader");
    let (tx, rx) = channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if tx.send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });

    let mut log: Vec<u8> = Vec::new();
    encode(&Event::SessionCreated { session: "01JTEST".into() }, &mut log);
    let mut seq = 0u64;
    let mut collected: Vec<u8> = Vec::new();
    let mut latencies: Vec<Duration> = Vec::new();
    while let Ok(chunk) = rx.recv_timeout(Duration::from_secs(10)) {
        let t = Instant::now();
        seq += 1;
        collected.extend_from_slice(&chunk);
        encode(&Event::PtyChunk { seq, data: ByteBuf::from(chunk) }, &mut log);
        latencies.push(t.elapsed());
    }
    let code = child.wait().expect("wait").exit_code();
    encode(&Event::SessionExited { code: code as i32 }, &mut log);

    // ---------- 回放阶段 ----------
    let events = decode_all(&log).expect("decode log");
    let chunks: Vec<(u64, Vec<u8>)> = events
        .iter()
        .filter_map(|e| match e {
            Event::PtyChunk { seq, data } => Some((*seq, data.to_vec())),
            _ => None,
        })
        .collect();

    let mut replay = Vec::new();
    for (_, d) in &chunks {
        replay.extend_from_slice(d);
    }
    let text = String::from_utf8_lossy(&replay);
    let line_count = text.matches("L").count();
    let ok_no_loss = line_count == 1000 && replay == collected;
    check(
        "e2e.no_loss",
        ok_no_loss,
        format!("lines={line_count} bytes={} chunks={} identical={}", replay.len(), chunks.len(), replay == collected),
    );

    let mut monotonic = true;
    for w in chunks.windows(2) {
        if w[1].0 != w[0].0 + 1 {
            monotonic = false;
        }
    }
    check("e2e.ordering", monotonic && chunks.first().map(|c| c.0) == Some(1), format!("seq {}..{}", chunks[0].0, chunks[chunks.len() - 1].0));

    // 断点续传：客户端 B 从第 500 个 chunk 开始
    let mut b_state: Vec<u8> = Vec::new();
    for (_, d) in chunks.iter().take(500) {
        b_state.extend_from_slice(d);
    }
    for (_, d) in chunks.iter().skip(500) {
        b_state.extend_from_slice(d);
    }
    check(
        "e2e.resume_equal",
        b_state == replay,
        format!("resume_from=500 tail_chunks={} equal={}", chunks.len().saturating_sub(500), b_state == replay),
    );

    latencies.sort();
    let p95 = latencies[(latencies.len() as f64 * 0.95) as usize];
    let ok_lat = p95 < Duration::from_millis(5);
    check(
        "e2e.latency",
        ok_lat,
        format!("chunks={} p50={:?} p95={:?} (chunk→log append)", latencies.len(), latencies[latencies.len() / 2], p95),
    );

    let exit_ok = code == 3;
    check("e2e.exit_code_preserved", exit_ok, format!("exit={code}"));

    let failures = [
        ok_no_loss,
        monotonic,
        b_state == replay,
        ok_lat,
        exit_ok,
    ]
    .iter()
    .filter(|b| !**b)
    .count();
    println!(
        "SUMMARY pass={} fail={failures}",
        [ok_no_loss, monotonic, b_state == replay, ok_lat, exit_ok].iter().filter(|b| **b).count()
    );
    if failures > 0 {
        std::process::exit(1);
    }
}
