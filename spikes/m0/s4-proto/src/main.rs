//! S4 验证：协议帧（CBOR + 长度前缀）、10k 事件回放、损坏帧的健壮性。
//!
//! 目标（ADR-0019）：10k 事件回放 < 1.5 s；损坏/截断帧返回错误而非 panic。

use std::io::{Cursor, Read, Write};
use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_bytes::ByteBuf;

const MAGIC: u8 = 0xC1; // 占位，实际协议由 chorus-proto 定义

#[derive(Serialize, Deserialize, Debug, Clone)]
enum Event {
    SessionCreated { session: String, host: String, workspace: String },
    AgentSpawned { session: String, agent: String, pid: u32 },
    PtyChunk { session: String, seq: u64, data: ByteBuf },
    ToolCall { session: String, tool: String, args: ByteBuf },
    ApprovalRequested { session: String, reason: String },
    FileChanged { session: String, path: String, additions: u32, deletions: u32 },
    SessionExited { session: String, code: i32 },
}

#[derive(Default, Debug)]
struct State {
    events: u64,
    bytes: u64,
    sessions: u64,
    chunks: u64,
    approvals: u64,
}

impl State {
    fn apply(&mut self, ev: &Event) {
        self.events += 1;
        match ev {
            Event::SessionCreated { .. } => self.sessions += 1,
            Event::PtyChunk { data, .. } => {
                self.chunks += 1;
                self.bytes += data.len() as u64;
            }
            Event::ApprovalRequested { .. } => self.approvals += 1,
            _ => {}
        }
    }
}

fn encode_frame(ev: &Event, out: &mut Vec<u8>) -> usize {
    let mut payload = Vec::new();
    ciborium::into_writer(ev, &mut payload).expect("encode");
    out.push(MAGIC);
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(&payload);
    5 + payload.len()
}

fn decode_frame(mut cursor: Cursor<&[u8]>, state: &mut State) -> Result<(), String> {
    loop {
        let pos = cursor.position() as usize;
        let buf = cursor.get_ref();
        if pos == buf.len() {
            return Ok(());
        }
        if buf.len() - pos < 5 {
            return Err("truncated header".into());
        }
        if buf[pos] != MAGIC {
            return Err(format!("bad magic 0x{:02x}", buf[pos]));
        }
        let len = u32::from_be_bytes([buf[pos + 1], buf[pos + 2], buf[pos + 3], buf[pos + 4]]) as usize;
        if buf.len() - pos - 5 < len {
            return Err(format!("truncated payload: want {len}, have {}", buf.len() - pos - 5));
        }
        let payload = &buf[pos + 5..pos + 5 + len];
        let ev: Event = ciborium::from_reader(payload).map_err(|e| format!("decode: {e}"))?;
        state.apply(&ev);
        cursor.set_position((pos + 5 + len) as u64);
    }
}

fn make_events(n: usize) -> Vec<Event> {
    let mut out = Vec::with_capacity(n);
    let mut seed: u64 = 0x1234_5678;
    let mut rnd = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) as usize
    };
    for i in 0..n {
        let session = format!("01J{:06}", i % 50);
        out.push(match i % 10 {
            0 => Event::SessionCreated { session: session.clone(), host: "host-a".into(), workspace: "/repo".into() },
            1 | 2 => Event::AgentSpawned { session: session.clone(), agent: "claude-code".into(), pid: 1000 + i as u32 },
            3..=7 => {
                let size = 1024 + rnd() % 1024;
                Event::PtyChunk { session: session.clone(), seq: i as u64, data: ByteBuf::from(vec![b'x'; size]) }
            }
            8 => Event::ToolCall { session: session.clone(), tool: "edit".into(), args: ByteBuf::from(vec![b'a'; 256 + rnd() % 512]) },
            9 if i % 20 == 9 => Event::ApprovalRequested { session: session.clone(), reason: "write outside workspace".into() },
            9 => Event::FileChanged { session: session.clone(), path: "src/main.rs".into(), additions: 12, deletions: 3 },
            _ => Event::SessionExited { session: session.clone(), code: 0 },
        });
    }
    out
}

fn check(name: &str, ok: bool, detail: impl AsRef<str>) -> bool {
    println!("CHECK {} {} {}", name, if ok { "PASS" } else { "FAIL" }, detail.as_ref());
    ok
}

fn main() {
    let n = 10_000usize;
    let events = make_events(n);
    let mut pass = 0u32;
    let mut fail = 0u32;

    // 1. 编码 + 落盘
    let t0 = Instant::now();
    let mut buf = Vec::with_capacity(32 << 20);
    for ev in &events {
        encode_frame(ev, &mut buf);
    }
    let encode_elapsed = t0.elapsed();
    let path = std::env::temp_dir().join("chorus-s4-events.bin");
    {
        let mut f = std::fs::File::create(&path).expect("create");
        f.write_all(&buf).expect("write");
        f.sync_all().ok();
    }
    let file_size = std::fs::metadata(&path).unwrap().len();
    let ok_enc = check(
        "encode.write_10k",
        encode_elapsed.as_millis() < 3000,
        format!("events={n} bytes={file_size} elapsed={:?} ({:.1} MiB/s)", encode_elapsed, file_size as f64 / 1_048_576.0 / encode_elapsed.as_secs_f64()),
    );
    pass += ok_enc as u32;
    fail += (!ok_enc) as u32;

    // 2. 读回并回放
    let mut raw = Vec::new();
    std::fs::File::open(&path).unwrap().read_to_end(&mut raw).unwrap();
    let t1 = Instant::now();
    let mut state = State::default();
    let res = decode_frame(Cursor::new(&raw), &mut state);
    let replay_elapsed = t1.elapsed();
    let ok_replay = check(
        "replay.10k_under_1.5s",
        res.is_ok() && state.events == n as u64 && replay_elapsed.as_millis() < 1500,
        format!("decoded={} sessions={} chunks={} approvals={} elapsed={:?} ({:.0} ev/s)", state.events, state.sessions, state.chunks, state.approvals, replay_elapsed, n as f64 / replay_elapsed.as_secs_f64()),
    );
    pass += ok_replay as u32;
    fail += (!ok_replay) as u32;

    // 3. 损坏帧：翻转 payload 字节
    let mut corrupted = raw.clone();
    let idx = corrupted.len() / 2;
    corrupted[idx] ^= 0xFF;
    let mut st2 = State::default();
    let r3 = decode_frame(Cursor::new(&corrupted), &mut st2);
    let ok_corrupt = check("robust.corrupt_frame_errors", r3.is_err(), format!("{:?}", r3.err()));
    pass += ok_corrupt as u32;
    fail += (!ok_corrupt) as u32;

    // 4. 截断帧
    let truncated = &raw[..raw.len() / 2];
    let mut st3 = State::default();
    let r4 = decode_frame(Cursor::new(truncated), &mut st3);
    let ok_trunc = check("robust.truncated_errors", r4.is_err(), format!("{:?}", r4.err()));
    pass += ok_trunc as u32;
    fail += (!ok_trunc) as u32;

    // 5. 随机垃圾 1000 帧：全部报错、不 panic
    let mut seed: u64 = 42;
    let mut bad = 0;
    for _ in 0..1000 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let mut junk = Vec::new();
        let len = 1 + (seed as usize % 64);
        for _ in 0..len {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            junk.push((seed >> 24) as u8);
        }
        let mut st = State::default();
        if decode_frame(Cursor::new(&junk), &mut st).is_ok() {
            bad += 1;
        }
    }
    let ok_fuzz = check("robust.random_frames", bad == 0, format!("panics=0 false_accepts={bad}"));
    pass += ok_fuzz as u32;
    fail += (!ok_fuzz) as u32;

    let _ = std::fs::remove_file(&path);
    println!("SUMMARY pass={pass} fail={fail}");
    if fail > 0 {
        std::process::exit(1);
    }
}
