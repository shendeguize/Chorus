//! Append-only 事件日志：每会话一个分段文件，记录为 CBOR 帧。
//!
//! 落盘策略可配置（[`FlushPolicy`]）：默认批量 flush（每 64 条或 50 ms），
//! 会话退出时显式 `sync`（flush + fsync）。崩溃只会丢尾部未落盘部分，且回放会丢弃半帧。

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use chorus_proto::{Event, EventRecord, FrameError, decode_record, encode_record};

/// 日志层错误。
#[derive(Debug, thiserror::Error)]
pub enum LogError {
    /// 文件系统错误。
    #[error("io failed: {0}")]
    Io(#[from] std::io::Error),
    /// 帧解码错误（尾部截断会被容忍，其余错误向上抛出）。
    #[error("frame decode failed: {0}")]
    Frame(#[from] FrameError),
    /// 会话 id 不合法（防止路径穿越）。
    #[error("invalid session id: {0}")]
    InvalidSession(String),
}

/// 批量落盘策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlushPolicy {
    /// 累计多少条后 flush。
    pub max_pending: usize,
    /// 距上次 flush 超过多久后 flush。
    pub max_delay: Duration,
}

impl Default for FlushPolicy {
    fn default() -> Self {
        Self {
            max_pending: 64,
            max_delay: Duration::from_millis(50),
        }
    }
}

impl FlushPolicy {
    /// 每条都 flush（测试/极端可靠场景）。
    pub fn immediate() -> Self {
        Self {
            max_pending: 1,
            max_delay: Duration::ZERO,
        }
    }
}

/// 触发压缩的日志大小（默认 4 MiB）。
pub const DEFAULT_COMPACT_AT_BYTES: u64 = 4 * 1024 * 1024;
/// 压缩后保留的尾部大小（默认 1 MiB）。
pub const DEFAULT_KEEP_BYTES: u64 = 1024 * 1024;

/// 日志统计（测试与观测用）。
#[derive(Debug, Default)]
pub struct LogStats {
    appends: AtomicU64,
    flushes: AtomicU64,
    syncs: AtomicU64,
}

impl LogStats {
    /// flush 次数。
    pub fn flushes(&self) -> u64 {
        self.flushes.load(Ordering::Relaxed)
    }
    /// fsync 次数。
    pub fn syncs(&self) -> u64 {
        self.syncs.load(Ordering::Relaxed)
    }
}

struct WriterState {
    writer: BufWriter<File>,
    pending: usize,
    last_flush: Instant,
}

/// 每会话一个分段文件的 append-only 事件日志。
pub struct EventLog {
    dir: PathBuf,
    policy: FlushPolicy,
    writers: Mutex<HashMap<String, WriterState>>,
    /// 压缩与追加互斥：避免压缩 rename 期间仍有 writer 指向旧 inode 导致丢数据。
    swap: Mutex<()>,
    stats: LogStats,
}

impl EventLog {
    /// 以默认批量策略打开日志目录。
    pub fn open(dir: impl AsRef<Path>) -> Result<Self, LogError> {
        Self::open_with(dir, FlushPolicy::default())
    }

    /// 以指定落盘策略打开日志目录。
    pub fn open_with(dir: impl AsRef<Path>, policy: FlushPolicy) -> Result<Self, LogError> {
        let dir = dir.as_ref().to_path_buf();
        fs::create_dir_all(&dir)?;
        Ok(Self {
            dir,
            policy,
            writers: Mutex::new(HashMap::new()),
            swap: Mutex::new(()),
            stats: LogStats::default(),
        })
    }

    /// 日志根目录。
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// 统计计数。
    pub fn stats(&self) -> &LogStats {
        &self.stats
    }

    /// 追加一条记录（按策略批量 flush）。
    pub fn append(&self, session: &str, record: &EventRecord) -> Result<(), LogError> {
        validate_session(session)?;
        let mut frame = Vec::new();
        encode_record(record, &mut frame)?;

        // 压缩进行时先等待：保证不会向已被 rename 覆盖的旧 inode 追加
        let _swap = self
            .swap
            .lock()
            .map_err(|_| std::io::Error::other("log swap poisoned"))?;
        let mut writers = self
            .writers
            .lock()
            .map_err(|_| std::io::Error::other("log writers poisoned"))?;
        let policy = self.policy;
        let entry = writers.entry(session.to_string()).or_insert_with(|| {
            let file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(self.path(session))
                .unwrap_or_else(|_| File::create(self.path(session)).expect("create log"));
            WriterState {
                writer: BufWriter::new(file),
                pending: 0,
                last_flush: Instant::now(),
            }
        });
        entry.writer.write_all(&frame)?;
        entry.pending += 1;
        self.stats.appends.fetch_add(1, Ordering::Relaxed);

        let due = entry.pending >= policy.max_pending.max(1)
            || entry.last_flush.elapsed() >= policy.max_delay;
        if due {
            entry.writer.flush()?;
            entry.pending = 0;
            entry.last_flush = Instant::now();
            self.stats.flushes.fetch_add(1, Ordering::Relaxed);
        }
        Ok(())
    }

    /// flush 所有会话的缓冲（不 fsync）。
    pub fn flush_all(&self) -> Result<(), LogError> {
        let mut writers = self
            .writers
            .lock()
            .map_err(|_| std::io::Error::other("log writers poisoned"))?;
        for state in writers.values_mut() {
            state.writer.flush()?;
            state.pending = 0;
            state.last_flush = Instant::now();
        }
        self.stats.flushes.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    /// flush + fsync 某个会话（会话结束/关键事件后调用）。
    pub fn sync_session(&self, session: &str) -> Result<(), LogError> {
        validate_session(session)?;
        let mut writers = self
            .writers
            .lock()
            .map_err(|_| std::io::Error::other("log writers poisoned"))?;
        if let Some(state) = writers.get_mut(session) {
            state.writer.flush()?;
            state.writer.get_ref().sync_all()?;
            state.pending = 0;
            state.last_flush = Instant::now();
            self.stats.syncs.fetch_add(1, Ordering::Relaxed);
        }
        Ok(())
    }

    /// 回放某个会话从 `from_seq`（含）开始的记录。
    ///
    /// 先 flush 缓冲保证语义；崩溃残留的半帧会被丢弃。
    pub fn replay(&self, session: &str, from_seq: u64) -> Result<Vec<EventRecord>, LogError> {
        validate_session(session)?;
        self.flush_all()?;
        let path = self.path(session);
        if !path.exists() {
            return Ok(Vec::new());
        }
        let mut buf = Vec::new();
        File::open(&path)?.read_to_end(&mut buf)?;
        let mut records = Vec::new();
        let mut rest = buf.as_slice();
        while !rest.is_empty() {
            match decode_record(rest) {
                Ok((record, used)) => {
                    if record.seq >= from_seq {
                        records.push(record);
                    }
                    rest = &rest[used..];
                }
                Err(FrameError::TruncatedHeader { .. } | FrameError::TruncatedPayload { .. }) => {
                    // 崩溃导致的尾部残缺：保留已解析部分
                    break;
                }
                Err(e) => return Err(LogError::Frame(e)),
            }
        }
        Ok(records)
    }

    /// 会话日志当前字节数（不存在为 0）。
    pub fn file_size(&self, session: &str) -> Result<u64, LogError> {
        validate_session(session)?;
        Ok(std::fs::metadata(self.path(session))
            .map(|m| m.len())
            .unwrap_or(0))
    }

    /// 压缩日志：保留首部会话元信息 + 尾部约 `keep_bytes` 的事件，
    /// 中间插入 `LogTruncated` 标记。返回被丢弃的最后序号（未压缩返回 None）。
    ///
    /// 与 append 的并发假设：同一会话的压缩应由该会话的写入线程调用。
    pub fn compact(&self, session: &str, keep_bytes: u64) -> Result<Option<u64>, LogError> {
        validate_session(session)?;
        // 持锁期间禁止 append，并先 flush + 丢弃旧 writer（关闭旧 inode 的 fd）
        let _swap = self
            .swap
            .lock()
            .map_err(|_| std::io::Error::other("log swap poisoned"))?;
        {
            let mut writers = self
                .writers
                .lock()
                .map_err(|_| std::io::Error::other("log writers poisoned"))?;
            if let Some(mut state) = writers.remove(session) {
                let _ = state.writer.flush();
            }
        }
        let records = self.replay(session, 0)?;
        if records.is_empty() {
            return Ok(None);
        }

        // 从尾部累计字节，决定保留边界
        let encoded: Vec<Vec<u8>> = records
            .iter()
            .map(|record| {
                let mut buf = Vec::new();
                encode_record(record, &mut buf)?;
                Ok(buf)
            })
            .collect::<Result<_, FrameError>>()?;
        let mut tail_start = records.len();
        let mut tail_bytes = 0u64;
        while tail_start > 0 {
            let size = encoded[tail_start - 1].len() as u64;
            if tail_bytes + size > keep_bytes {
                break;
            }
            tail_bytes += size;
            tail_start -= 1;
        }
        if tail_start == 0 {
            return Ok(None); // 整个日志都在保留范围内
        }
        // tail_start == records.len() 表示**最后一条记录本身就比 keep_bytes 大**。
        // 原代码随后用 `records[tail_start]` 取 ts_ms 会越界 panic
        // （v0.9.142 实测：测试里 keep_bytes=8 KB 而 PtyChunk 单条最大 32 KB，
        //  分片大小随机使它偶发出现；生产默认 1 MB keep / 32 KB chunk 不会中）。
        // 正确做法是**至少保留最后一条**：否则压缩永远返回 None，日志只增不减。
        if tail_start >= records.len() {
            tail_start = records.len().saturating_sub(1);
            if tail_start == 0 {
                return Ok(None); // 只有一条记录，没什么可丢的
            }
            tail_bytes = encoded[records.len() - 1].len() as u64;
        }

        // 首部元信息：SessionCreated / AgentSpawned（每个只留第一条）
        let mut header: Vec<&EventRecord> = Vec::new();
        for record in &records[..tail_start] {
            let keep = matches!(record.event, Event::SessionCreated { .. })
                || matches!(record.event, Event::AgentSpawned { .. });
            if keep {
                header.push(record);
            }
        }
        let dropped_through = records[tail_start - 1].seq;

        let mut out = Vec::new();
        for record in &header {
            encode_record(record, &mut out)?;
        }
        encode_record(
            &EventRecord {
                seq: dropped_through,
                ts_ms: records[tail_start].ts_ms,
                event: Event::LogTruncated {
                    session: session.to_string(),
                    dropped_through_seq: dropped_through,
                    kept_bytes: tail_bytes,
                },
            },
            &mut out,
        )?;
        for record in &records[tail_start..] {
            encode_record(record, &mut out)?;
        }

        let path = self.path(session);
        let tmp = path.with_extension("log.tmp");
        {
            let mut file = File::create(&tmp)?;
            file.write_all(&out)?;
            file.sync_all()?;
        }
        std::fs::rename(&tmp, &path)?;
        Ok(Some(dropped_through))
    }

    /// 列出已有会话 id（按文件名排序）。
    pub fn sessions(&self) -> Result<Vec<String>, LogError> {
        let mut out = Vec::new();
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if let Some(id) = name.strip_suffix(".log") {
                out.push(id.to_string());
            }
        }
        out.sort();
        Ok(out)
    }

    /// 已有日志的会话 id（按名字排序）。
    pub fn session_ids(&self) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut ids: Vec<String> = entries
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                name.strip_suffix(".log").map(str::to_string)
            })
            .collect();
        ids.sort();
        ids
    }

    fn path(&self, session: &str) -> PathBuf {
        self.dir.join(format!("{session}.log"))
    }
}

fn validate_session(session: &str) -> Result<(), LogError> {
    let ok = !session.is_empty()
        && session.len() <= 64
        && session
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if ok {
        Ok(())
    } else {
        Err(LogError::InvalidSession(session.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chorus_proto::{Event, EventRecord};
    use serde_bytes::ByteBuf;

    fn tmp_dir(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "chorus-core-log-{}-{}-{tag}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    fn rec(seq: u64) -> EventRecord {
        EventRecord {
            seq,
            ts_ms: 1_700_000_000_000 + seq,
            event: Event::PtyChunk {
                seq,
                data: ByteBuf::from(vec![b'x'; 64]),
            },
        }
    }

    #[test]
    fn append_replay_and_resume() {
        let dir = tmp_dir("resume");
        let log = EventLog::open(&dir).unwrap();
        for seq in 1..=10 {
            log.append("s1", &rec(seq)).unwrap();
        }
        assert_eq!(log.sessions().unwrap(), vec!["s1".to_string()]);
        let all = log.replay("s1", 0).unwrap();
        assert_eq!(all.len(), 10);
        assert_eq!(all[0].seq, 1);
        let tail = log.replay("s1", 6).unwrap();
        assert_eq!(tail.len(), 5);
        assert_eq!(tail[0].seq, 6);
        assert!(log.replay("missing", 0).unwrap().is_empty());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn replay_tolerates_truncated_tail() {
        let dir = tmp_dir("truncated");
        let log = EventLog::open(&dir).unwrap();
        for seq in 1..=3 {
            log.append("s1", &rec(seq)).unwrap();
        }
        log.flush_all().unwrap();
        // 模拟崩溃：在半帧处截断
        let path = dir.join("s1.log");
        let full = std::fs::read(&path).unwrap();
        std::fs::write(&path, &full[..full.len() - 7]).unwrap();
        // 需要新开 log 让 writer 重新打开文件
        let log2 = EventLog::open(&dir).unwrap();
        let records = log2.replay("s1", 0).unwrap();
        assert_eq!(records.len(), 2, "最后一条半帧应被丢弃");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn rejects_path_traversal_session_ids() {
        let dir = tmp_dir("traversal");
        let log = EventLog::open(&dir).unwrap();
        assert!(log.append("../evil", &rec(1)).is_err());
        assert!(log.replay("a/b", 0).is_err());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn batching_reduces_flushes_and_keeps_replay_complete() {
        let dir = tmp_dir("batch");
        let policy = FlushPolicy {
            max_pending: 16,
            max_delay: Duration::from_secs(60),
        };
        let log = EventLog::open_with(&dir, policy).unwrap();
        for seq in 1..=100 {
            log.append("s1", &rec(seq)).unwrap();
        }
        let flushes = log.stats().flushes();
        assert!(flushes <= 10, "flushes={flushes} 应远小于 100");
        let records = log.replay("s1", 0).unwrap();
        assert_eq!(records.len(), 100, "replay 前 flush 必须保证完整");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn immediate_policy_flushes_every_append() {
        let dir = tmp_dir("immediate");
        let log = EventLog::open_with(&dir, FlushPolicy::immediate()).unwrap();
        for seq in 1..=5 {
            log.append("s1", &rec(seq)).unwrap();
        }
        assert_eq!(log.stats().flushes(), 5);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn compaction_keeps_header_and_tail() {
        let dir = tmp_dir("compact");
        let log = EventLog::open(&dir).unwrap();
        log.append(
            "s1",
            &EventRecord {
                seq: 1,
                ts_ms: 1,
                event: Event::SessionCreated {
                    session: "s1".into(),
                    host: "local".into(),
                    workspace: "/tmp/ws".into(),
                },
            },
        )
        .unwrap();
        log.append(
            "s1",
            &EventRecord {
                seq: 2,
                ts_ms: 2,
                event: Event::AgentSpawned {
                    session: "s1".into(),
                    agent: "fake".into(),
                    pid: 42,
                },
            },
        )
        .unwrap();
        for seq in 3..=1000 {
            let mut record = rec(seq);
            record.event = Event::PtyChunk {
                seq,
                data: ByteBuf::from(vec![b'x'; 512]),
            };
            log.append("s1", &record).unwrap();
        }
        let before = log.file_size("s1").unwrap();
        assert!(before > 300 * 1024, "before={before}");

        let dropped = log.compact("s1", 32 * 1024).unwrap().expect("应压缩");
        assert!(dropped > 2 && dropped < 1000);
        let after = log.file_size("s1").unwrap();
        assert!(after < before / 2, "before={before} after={after}");

        let records = log.replay("s1", 0).unwrap();
        assert!(matches!(records[0].event, Event::SessionCreated { .. }));
        assert!(matches!(records[1].event, Event::AgentSpawned { .. }));
        match &records[2].event {
            Event::LogTruncated {
                dropped_through_seq,
                ..
            } => assert_eq!(*dropped_through_seq, dropped),
            other => panic!("第三条应是 LogTruncated: {other:?}"),
        }
        assert_eq!(records[2].seq, dropped);
        // 尾部保留，最后一条仍是 seq 1000
        assert_eq!(records.last().unwrap().seq, 1000);
        // 序号单调
        let mut last = 0;
        for record in &records {
            assert!(record.seq >= last, "seq 应单调");
            last = record.seq;
        }
        // 断点续传仍可用
        let tail = log.replay("s1", 1000).unwrap();
        assert_eq!(tail.len(), 1);
        assert_eq!(tail[0].seq, 1000);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn compaction_is_noop_for_small_logs() {
        let dir = tmp_dir("compact-noop");
        let log = EventLog::open(&dir).unwrap();
        log.append("s1", &rec(1)).unwrap();
        assert!(log.compact("s1", 1024 * 1024).unwrap().is_none());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn sync_session_counts_and_persists() {
        let dir = tmp_dir("sync");
        let log = EventLog::open(&dir).unwrap();
        for seq in 1..=3 {
            log.append("s1", &rec(seq)).unwrap();
        }
        log.sync_session("s1").unwrap();
        assert_eq!(log.stats().syncs(), 1);
        let n = std::fs::metadata(dir.join("s1.log")).unwrap().len();
        assert!(n > 0);
        std::fs::remove_dir_all(dir).ok();
    }
    /// 最后一条记录**本身就比 keep_bytes 大** 时，`compact` 不能越界 panic。
    ///
    /// 背景（v0.9.142）：CI 上 `long_session_compacts_and_replays_truncation_marker`
    /// 偶发失败，panic 在 `records[tail_start].ts_ms` —— 因为尾部累计循环一次都没走，
    /// `tail_start` 仍等于 `records.len()`。本地复现不了（PtyChunk 合并大小与平台有关）。
    #[test]
    fn compact_handles_single_record_larger_than_keep_bytes() {
        let dir = tmp_dir("compact-huge");
        let log = EventLog::open(&dir).unwrap();
        log.append(
            "s1",
            &EventRecord {
                seq: 1,
                ts_ms: 1,
                event: Event::SessionCreated {
                    session: "s1".into(),
                    host: "local".into(),
                    workspace: "/tmp/ws".into(),
                },
            },
        )
        .unwrap();
        // 单条 64 KB 的 chunk，而 keep_bytes 只有 1 KB —— 没有可保留的尾部
        log.append(
            "s1",
            &EventRecord {
                seq: 2,
                ts_ms: 2,
                event: Event::PtyChunk {
                    seq: 2,
                    data: ByteBuf::from(vec![b'x'; 64 * 1024]),
                },
            },
        )
        .unwrap();
        // 必须不 panic；且**至少保留最后一条记录**（否则压缩永远不生效、日志只增不减）
        let r = log.compact("s1", 1024).unwrap();
        assert!(
            r.is_some(),
            "单条超限时也应能压缩（至少保留最后一条），实际 {r:?}"
        );
        let records = log.replay("s1", 0).unwrap();
        // 首部 SessionCreated + LogTruncated 标记 + 最后一条 PtyChunk
        assert!(records.len() >= 2, "records={}", records.len());
        assert!(
            matches!(records.last().unwrap().event, Event::PtyChunk { .. }),
            "最后一条记录应被保留"
        );
        assert!(
            records
                .iter()
                .any(|r| matches!(r.event, Event::LogTruncated { .. })),
            "应出现压缩标记"
        );
    }
}
